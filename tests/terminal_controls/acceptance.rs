//! Phase 3D acceptance (independent): the real terminal loop over
//! the real `PersistentHeadless` session port must agree with the
//! headless client on history, outcomes, and closure — including
//! each Phase 2 `init.lua` replacement, save-failure exit, live
//! interruption without replay, and a true shutdown + reopen that
//! recovers a missing saved result without replay. Overflow, stale pages, and
//! resize are exercised through the real `TerminalCore` where the
//! loop offers no deterministic race to force; spinner progress is
//! exercised through the running loop against a gated model.
//!
//! Everything is offline and deterministic: strict scripted models
//! (an unexpected attempt panics), real Lua plugins and stores,
//! injected input queues and a capturing sink. Waits are bounded
//! polls on observable state (`yield_now`, never sleeps) under the
//! parent fixture's deadlock guard.

use mote::headless::PreparedRoute;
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
    Call, CancelToken, Entry, Fault, Limits, Message, Model, ModelError, ModelResolver, Page,
    Pending, Phase, Record, Reply, Request, ResultOf, Snapshot,
};
use mote::headless::{PersistentConfig, PersistentHeadless};
use serde_json::{Value, json};

use super::{Fixture, QueueModel, TestResolver, session_records, turn_ok, within};
use mote::terminal::{
    CaptureSink, Clock, Effect, InputEvent, LoopConfig, ManualClock, PagePurpose, PageToken,
    SharedQueueInput, TerminalCore, TraceEntry, WriteKind, run_terminal,
};
use tokio::sync::Notify;

const README_PROMPT: &str = "Fix the README typo and explain it";
const TYPO_CONTENT: &str = "# Proejct\nFix teh typo in this file.\n";
const FIXED_CONTENT: &str = "# Proejct\nFix the typo in this file.\n";
const EDIT_OUTCOME: &str = "Replaced 1 occurrence in README.md.";

// ---------------------------------------------------------------------------
// Shared scripted-scenario helpers.
// ---------------------------------------------------------------------------

fn scripted_call(id: &str, name: &str, args: Value) -> Call {
    Call {
        id: id.to_string(),
        name: name.to_string(),
        args: args.to_string(),
    }
}

/// The shared README scenario: read (c1), fix the "teh" typo (c2),
/// then explain. Exactly one edit lands in the file.
fn script_readme(model: &QueueModel) {
    model.reply(
        "",
        vec![scripted_call("c1", "read", json!({ "path": "README.md" }))],
    );
    model.reply(
        "",
        vec![scripted_call(
            "c2",
            "edit",
            json!({ "path": "README.md", "old": "teh", "new": "the" }),
        )],
    );
    model.reply("Explained: 'teh' now reads 'the'.", vec![]);
}

fn outcomes_named(records: &[Value], id: &str) -> Vec<Value> {
    records
        .iter()
        .filter(|record| {
            record["entry"]["kind"] == "tool" && record["entry"]["outcome"]["id"] == id
        })
        .cloned()
        .collect()
}

/// The six persisted entries of `script_readme`, with both original
/// call ids resolved exactly once and the file fixed exactly once.
fn assert_typo_records(records: &[Value], readme: &Path) {
    assert_eq!(records.len(), 6, "six entries persisted: {records:?}");
    for (index, record) in records.iter().enumerate() {
        assert_eq!(
            record["pos"],
            json!(index + 1),
            "positions are contiguous from 1: {records:?}"
        );
    }
    let kinds: Vec<&str> = records
        .iter()
        .map(|r| r["entry"]["kind"].as_str().expect("entry kind"))
        .collect();
    assert_eq!(
        kinds,
        [
            "user",
            "assistant",
            "tool",
            "assistant",
            "tool",
            "assistant"
        ],
        "entry sequence: {records:?}"
    );
    assert_eq!(records[1]["entry"]["reply"]["calls"][0]["id"], json!("c1"));
    assert_eq!(
        records[1]["entry"]["reply"]["calls"][0]["name"],
        json!("read")
    );
    assert_eq!(records[3]["entry"]["reply"]["calls"][0]["id"], json!("c2"));
    assert_eq!(
        records[3]["entry"]["reply"]["calls"][0]["name"],
        json!("edit")
    );
    let read_outcomes = outcomes_named(records, "c1");
    assert_eq!(read_outcomes.len(), 1, "c1 resolved once: {records:?}");
    assert_eq!(
        read_outcomes[0]["entry"]["outcome"]["content"],
        json!(TYPO_CONTENT),
        "c1 read the typo version"
    );
    let edit_outcomes = outcomes_named(records, "c2");
    assert_eq!(edit_outcomes.len(), 1, "c2 resolved once (no replay)");
    assert_eq!(
        edit_outcomes[0]["entry"]["outcome"]["content"],
        json!(EDIT_OUTCOME)
    );
    assert!(
        records[5]["entry"]["reply"]["text"]
            .as_str()
            .expect("explanation text")
            .contains("Explained")
    );
    assert_eq!(
        std::fs::read_to_string(readme).unwrap(),
        FIXED_CONTENT,
        "file fixed exactly once"
    );
}

fn typed_events(text: &str) -> Vec<InputEvent> {
    text.chars().map(InputEvent::Char).collect()
}

fn prompt_events(text: &str) -> Vec<InputEvent> {
    let mut events = typed_events(text);
    events.push(InputEvent::Enter);
    events
}

/// Poll an observable condition without sleeping; the parent
/// deadlock guard bounds the wait.
async fn wait_for<F: Fn() -> bool>(condition: F) {
    within(async move {
        while !condition() {
            tokio::task::yield_now().await;
        }
    })
    .await
}

fn committed_lines(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> Vec<String> {
    trace
        .lock()
        .unwrap()
        .iter()
        .filter(|entry| entry.kind == WriteKind::Committed)
        .flat_map(|entry| entry.lines.clone())
        .collect()
}

fn live_write_count(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> usize {
    trace
        .lock()
        .unwrap()
        .iter()
        .filter(|entry| entry.kind == WriteKind::Live)
        .count()
}

/// Actual render-trace counts (committed writes, committed lines,
/// live writes, live lines) read straight from the capture sink.
fn trace_counts(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> (usize, usize, usize, usize) {
    let entries = trace.lock().unwrap();
    let committed_writes: Vec<&TraceEntry> = entries
        .iter()
        .filter(|entry| entry.kind == WriteKind::Committed)
        .collect();
    let live_writes: Vec<&TraceEntry> = entries
        .iter()
        .filter(|entry| entry.kind == WriteKind::Live)
        .collect();
    (
        committed_writes.len(),
        committed_writes.iter().map(|entry| entry.lines.len()).sum(),
        live_writes.len(),
        live_writes.iter().map(|entry| entry.lines.len()).sum(),
    )
}

/// Whether any traced write (live or committed) carries `needle`.
/// Used to gate on the core having processed a live event, which
/// is only observable through the sink trace.
fn trace_contains(trace: &Arc<Mutex<Vec<TraceEntry>>>, needle: &str) -> bool {
    trace
        .lock()
        .unwrap()
        .iter()
        .any(|entry| entry.lines.iter().any(|line| line.contains(needle)))
}

/// Whether the latest live frame carries `needle` (grouped live
/// rows are redrawn in place until the group closes, so only the
/// newest live write reflects the settled call states).
fn latest_live_contains(trace: &Arc<Mutex<Vec<TraceEntry>>>, needle: &str) -> bool {
    trace
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|entry| entry.kind == WriteKind::Live)
        .is_some_and(|entry| entry.lines.iter().any(|line| line.contains(needle)))
}

fn loop_config() -> LoopConfig {
    LoopConfig {
        width: 80,
        height: 24,
        tick_interval: Duration::from_millis(1),
    }
}

/// End a running terminal the way a user does: Ctrl-C on an idle,
/// empty composer quits. The key is re-pressed if the loop was
/// still draining the finished turn's last live event (the first
/// press then interrupts instead of quitting).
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

struct TerminalRun {
    records: Vec<Value>,
    requests: Vec<Request>,
    committed: Vec<String>,
    headless: Arc<PersistentHeadless>,
}

/// Run the README scenario by typing into the real terminal loop
/// over the real session port, and quit through the keyboard.
async fn readme_via_terminal(fx: &Fixture, init: Option<PathBuf>, filename: &str) -> TerminalRun {
    let model = QueueModel::new();
    script_readme(&model);
    let hl = fx.headless(model.clone(), init);
    within(hl.create("s1")).await.unwrap();

    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let trace = sink.trace_handle();
    let input = SharedQueueInput::new();
    let handle = tokio::spawn(run_terminal(
        Arc::clone(&hl),
        input.clone(),
        sink,
        clock,
        loop_config(),
    ));
    for event in prompt_events(README_PROMPT) {
        input.push(event);
    }
    wait_for(|| hl.confirmed_through() == 6 && !hl.is_busy()).await;
    let outcome = within(finish_terminal(input, handle)).await;
    outcome.unwrap_or_else(|fault| panic!("terminal run failed: {fault:?}"));

    TerminalRun {
        records: session_records(&fx.store_root, filename),
        requests: model.requests(),
        committed: committed_lines(&trace),
        headless: hl,
    }
}

/// The same scenario through the headless client alone.
async fn readme_via_headless(fx: &Fixture, init: Option<PathBuf>, filename: &str) -> TerminalRun {
    let model = QueueModel::new();
    script_readme(&model);
    let hl = fx.headless(model.clone(), init);
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, README_PROMPT).await;
    within(hl.shutdown()).await;
    TerminalRun {
        records: session_records(&fx.store_root, filename),
        requests: model.requests(),
        committed: Vec::new(),
        headless: hl,
    }
}

/// Headless and terminal must agree on persisted history and on
/// every request the model saw.
fn assert_clients_agree(headless: &TerminalRun, terminal: &TerminalRun) {
    assert_eq!(
        headless.records, terminal.records,
        "persisted histories diverge"
    );
    assert_eq!(
        headless.requests, terminal.requests,
        "model requests diverge"
    );
}

fn assert_terminal_printed_the_turn(committed: &[String]) {
    assert!(
        committed.iter().any(|line| line.contains(README_PROMPT)),
        "user prompt printed once: {committed:?}"
    );
    assert!(
        committed.iter().any(|line| line.contains("Explained:")),
        "explanation printed: {committed:?}"
    );
    assert_eq!(
        committed
            .iter()
            .filter(|line| line.contains(README_PROMPT))
            .count(),
        1,
        "prompt never re-committed: {committed:?}"
    );
}

// ---------------------------------------------------------------------------
// Native tools: full parity between clients, resize-safe scrollback.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn terminal_matches_headless_on_readme_scenario() {
    let headless_fx = Fixture::new();
    headless_fx.write("work/README.md", TYPO_CONTENT);
    let headless = readme_via_headless(&headless_fx, None, "s1.jsonl").await;
    assert_typo_records(&headless.records, &headless_fx.work.join("README.md"));

    let terminal_fx = Fixture::new();
    terminal_fx.write("work/README.md", TYPO_CONTENT);
    let terminal = readme_via_terminal(&terminal_fx, None, "s1.jsonl").await;
    assert_typo_records(&terminal.records, &terminal_fx.work.join("README.md"));
    assert_clients_agree(&headless, &terminal);
    assert_terminal_printed_the_turn(&terminal.committed);
    within(terminal.headless.shutdown()).await;
}

// ---------------------------------------------------------------------------
// Phase 2 replacement 1: the Lua reader tool, through the terminal.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn terminal_runs_phase2_reader_swap_in_parity_with_headless() {
    fn reader_init(fx: &Fixture) -> PathBuf {
        let readme_abs = fx.work.join("README.md");
        fx.write(
            "plugins/reader.lua",
            &format!(
                r#"return {{ setup = function()
    mote.tools.register("read", function(_call)
        local text = mote.fs.read_text("{}")
        return text or "plugin-read-missing"
    end, {{ type = "object", title = "PLUGINREAD" }})
end }}"#,
                readme_abs.display()
            ),
        );
        fx.write("plugins/init.lua", r#"return { "./reader.lua" }"#)
    }

    let headless_fx = Fixture::new();
    headless_fx.write("work/README.md", TYPO_CONTENT);
    let headless =
        readme_via_headless(&headless_fx, Some(reader_init(&headless_fx)), "s1.jsonl").await;

    let terminal_fx = Fixture::new();
    terminal_fx.write("work/README.md", TYPO_CONTENT);
    let terminal =
        readme_via_terminal(&terminal_fx, Some(reader_init(&terminal_fx)), "s1.jsonl").await;

    assert_typo_records(&terminal.records, &terminal_fx.work.join("README.md"));
    assert_clients_agree(&headless, &terminal);
    let read_def = terminal.requests[0]
        .tools
        .iter()
        .find(|definition| definition.name == "read")
        .expect("read definition present");
    assert!(
        read_def.schema.contains("PLUGINREAD"),
        "sole plugin reader selected through the terminal: {}",
        read_def.schema
    );
    assert_terminal_printed_the_turn(&terminal.committed);
    within(terminal.headless.shutdown()).await;
}

// ---------------------------------------------------------------------------
// Phase 2 replacement 2: the Lua context manager, through the terminal.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn terminal_runs_phase2_context_manager_swap_in_parity_with_headless() {
    fn manager_init(fx: &Fixture) -> PathBuf {
        fx.write(
            "plugins/manager.lua",
            r#"return { setup = function()
    mote.context.register({
        select = function(ctx)
            local items = {}
            items[#items + 1] = { kind = "new", message = { kind = "instruction", text = "custom-manager-guidance" } }
            if ctx.through ~= nil and ctx.through >= 1 then
                items[#items + 1] = { kind = "history", first = 1, last = ctx.through }
            end
            return items
        end,
        compact = function(_ctx) return nil end,
    })
end }"#,
        );
        fx.write("plugins/init.lua", r#"return { "./manager.lua" }"#)
    }

    let headless_fx = Fixture::new();
    headless_fx.write("work/README.md", TYPO_CONTENT);
    let headless =
        readme_via_headless(&headless_fx, Some(manager_init(&headless_fx)), "s1.jsonl").await;

    let terminal_fx = Fixture::new();
    terminal_fx.write("work/README.md", TYPO_CONTENT);
    let terminal =
        readme_via_terminal(&terminal_fx, Some(manager_init(&terminal_fx)), "s1.jsonl").await;

    assert_typo_records(&terminal.records, &terminal_fx.work.join("README.md"));
    assert_clients_agree(&headless, &terminal);
    assert_eq!(terminal.requests.len(), 3);
    for request in &terminal.requests {
        assert_eq!(
            request.input[0],
            Message::Instruction("custom-manager-guidance".to_string()),
            "custom manager shapes every terminal-driven request"
        );
    }
    assert_eq!(terminal.headless.last_preparations(), 3);
    assert_terminal_printed_the_turn(&terminal.committed);
    within(terminal.headless.shutdown()).await;
}

// ---------------------------------------------------------------------------
// Phase 2 replacement 3: a real Lua session store, through the
// terminal — plus its save-failure mode exiting the loop cleanly.
// ---------------------------------------------------------------------------

/// A minimal but real Lua session store over `mote.store.io`
/// (file "c-<id>.dat": header line + RecordData lines). `fail_pos`
/// makes the append of that position fail outright.
fn custom_store_source(fail_pos: Option<u64>) -> String {
    let fail = fail_pos.map_or("-1".to_string(), |pos| pos.to_string());
    r#"local FAIL_POS = __FAIL__
local current = nil
local function fname(id) return "c-" .. id .. ".dat" end
local function descriptor(s)
    return { id = s.id, directory = s.directory,
        lineage = { parent = s.parent, forked_through = s.forked_through },
        confirmed = s.confirmed }
end
local function normalize(rec)
    if type(rec) == "table" and type(rec.entry) == "table" and rec.entry.kind == "assistant" then
        local reply = rec.entry.reply
        if reply ~= nil and (reply.calls == nil or (type(reply.calls) == "table" and #reply.calls == 0)) then
            reply.calls = mote.json.array()
        end
    end
    return rec
end
local function load(id)
    local handle = mote.store.io.open(fname(id))
    local len = mote.store.io.len(handle)
    local text = mote.store.io.read_at(handle, 0, len)
    local sess = { id = id, handle = handle, file_len = len, records = {}, raw = {}, confirmed = 0 }
    local first = true
    for line in string.gmatch(text, "([^\n]*)\n") do
        if first then
            local h = mote.json.decode(line)
            sess.directory = h.directory
            sess.parent = h.parent
            sess.forked_through = h.forked_through
            first = false
        elseif line ~= "" then
            local rec = normalize(mote.json.decode(line))
            sess.records[#sess.records + 1] = rec
            sess.raw[#sess.raw + 1] = line
            if rec.pos > sess.confirmed then sess.confirmed = rec.pos end
        end
    end
    return sess
end
local function list_sessions()
    local files = mote.store.io.list("")
    local ids = {}
    for i = 1, #files do
        local id = string.match(files[i].name, "^c%-(.+)%.dat$")
        if id ~= nil then ids[#ids + 1] = id end
    end
    table.sort(ids)
    local out = mote.json.array()
    for _, id in ipairs(ids) do out[#out + 1] = descriptor(load(id)) end
    return out
end
local function create_session(id, directory)
    local handle = mote.store.io.create_exclusive(fname(id))
    local header = mote.json.encode({ mote_header = 1, id = id, directory = directory }) .. "\n"
    if mote.store.io.append(handle, 0, header) ~= #header then error("short header write") end
    current = { id = id, handle = handle, directory = directory, confirmed = 0, file_len = #header, records = {}, raw = {} }
    return descriptor(current)
end
local function open_session(id)
    current = load(id)
    return { descriptor = descriptor(current) }
end
local function read_range(id, first, last)
    local sess = load(id)
    local out = mote.json.array()
    for _, rec in ipairs(sess.records) do
        if rec.pos >= first and rec.pos <= last then out[#out + 1] = rec end
    end
    local nxt = nil
    if last < sess.confirmed then nxt = last + 1 end
    return { records = out, next = nxt }
end
local function append_record(record)
    local sess = current
    if sess == nil then error("append with no open session") end
    local pos = record.pos
    if pos == FAIL_POS then error("simulated save failure at pos " .. tostring(pos)) end
    if pos ~= sess.confirmed + 1 then error("append gap at " .. tostring(pos)) end
    normalize(record)
    local line = mote.json.encode(record) .. "\n"
    local next_len = sess.file_len + #line
    if mote.store.io.append(sess.handle, sess.file_len, line) ~= next_len then error("short write") end
    sess.file_len = next_len
    sess.confirmed = pos
    return pos
end
local function fork_session(req)
    local parent = load(req.parent)
    local through = req.through
    local base = req.parent .. "-f" .. through
    local child_id = base
    local n = 2
    while true do
        local ok = pcall(mote.store.io.open, fname(child_id))
        if not ok then break end
        n = n + 1
        child_id = base .. "-" .. n
    end
    local directory = req.directory_override or parent.directory
    local handle = mote.store.io.create_exclusive(fname(child_id))
    local body = mote.json.encode({ mote_header = 1, id = child_id, directory = directory, parent = req.parent, forked_through = through }) .. "\n"
    for i = 1, through do body = body .. parent.raw[i] .. "\n" end
    if mote.store.io.append(handle, 0, body) ~= #body then error("short fork write") end
    return { id = child_id, directory = directory, lineage = { parent = req.parent, forked_through = through }, confirmed = through }
end
return { setup = function(_opts)
    mote.store.register({
        list = list_sessions, create = create_session, open = open_session,
        read = read_range, fork = fork_session, append = append_record,
    })
end }
"#
    .replace("__FAIL__", &fail)
}

fn custom_store_init(fx: &Fixture, fail_pos: Option<u64>) -> PathBuf {
    fx.write("plugins/store.lua", &custom_store_source(fail_pos));
    fx.write(
        "plugins/init.lua",
        r#"return { { name = "bundled.store", enabled = false }, "./store.lua" }"#,
    )
}

#[tokio::test]
async fn terminal_runs_phase2_custom_store_swap_in_parity_with_headless() {
    let decoy = "{\"mote_header\":1,\"id\":\"s1\",\"directory\":\"/nowhere\"}\n{\"pos\":1,\"entry\":{\"kind\":\"user\",\"user\":\"poison-same-stem\"}}\n";

    let headless_fx = Fixture::new();
    headless_fx.write("work/README.md", TYPO_CONTENT);
    headless_fx.write("store/s1.jsonl", decoy);
    let headless = readme_via_headless(
        &headless_fx,
        Some(custom_store_init(&headless_fx, None)),
        "c-s1.dat",
    )
    .await;

    let terminal_fx = Fixture::new();
    terminal_fx.write("work/README.md", TYPO_CONTENT);
    terminal_fx.write("store/s1.jsonl", decoy);
    let terminal = readme_via_terminal(
        &terminal_fx,
        Some(custom_store_init(&terminal_fx, None)),
        "c-s1.dat",
    )
    .await;

    assert!(terminal_fx.store_root.join("c-s1.dat").exists());
    assert_typo_records(&terminal.records, &terminal_fx.work.join("README.md"));
    assert_clients_agree(&headless, &terminal);
    assert!(
        !terminal
            .records
            .iter()
            .any(|record| record.to_string().contains("poison")),
        "decoy backend content never entered the custom-store session"
    );
    assert_eq!(
        std::fs::read_to_string(terminal_fx.store_root.join("s1.jsonl")).unwrap(),
        decoy,
        "decoy file left byte-identical"
    );
    assert_terminal_printed_the_turn(&terminal.committed);
    within(terminal.headless.shutdown()).await;
}

#[tokio::test]
async fn terminal_save_failure_exits_cleanly_with_error() {
    let fx = Fixture::new();
    fx.write("work/README.md", TYPO_CONTENT);
    // The append of pos 2 — the sole assistant record — fails.
    // The script is deliberately a single final answer with no
    // calls and no following reply: persistence is asynchronous
    // (acceptance replies before the writer confirms), so a
    // multi-step script could advance through further attempts
    // before the writer's failure is observed. With one no-calls
    // answer there is no next scripted request to consume, and
    // step completion is held until pos 2 confirms — which never
    // happens — so the save fault is the only way the turn ends.
    // No timing assumption is baked into the assertions below.
    let init = custom_store_init(&fx, Some(2));
    let model = QueueModel::new();
    model.reply("answer that cannot be saved", vec![]);
    let hl = fx.headless(model.clone(), Some(init));
    within(hl.create("s1")).await.unwrap();

    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let input = SharedQueueInput::new();
    let handle = tokio::spawn(run_terminal(
        Arc::clone(&hl),
        input.clone(),
        sink,
        clock,
        loop_config(),
    ));
    for event in prompt_events(README_PROMPT) {
        input.push(event);
    }
    // The loop must finish the sink and return the save fault —
    // neither hang nor report success. `within` is the proof of
    // termination; the Ok arm would mean it kept running or
    // swallowed the failure.
    let joined = within(handle).await.expect("terminal task panicked");
    assert!(
        matches!(joined, Err(Fault::Save(_))),
        "save failure propagates out of the terminal: {joined:?}"
    );
    // Only the user record (pos 1) landed before the failed save.
    let records = session_records(&fx.store_root, "c-s1.dat");
    assert_eq!(records.len(), 1, "no partial assistant record: {records:?}");
    assert_eq!(records[0]["entry"]["kind"], json!("user"));
    assert_eq!(
        model.requests().len(),
        1,
        "exactly one attempt ran — the single scripted answer, with no retry or fallback request"
    );
    model.check_exhausted();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// Interrupted turn: spinner ticks commit nothing, resume replays
// nothing (gated model, real loop).
// ---------------------------------------------------------------------------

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
}

enum GatedScript {
    Ready(Reply),
    Gated(Reply, Arc<Gate>),
}

struct GatedModel {
    queue: Mutex<VecDeque<GatedScript>>,
    captured: Mutex<Vec<Request>>,
}

impl GatedModel {
    fn new() -> Arc<GatedModel> {
        Arc::new(GatedModel {
            queue: Mutex::new(VecDeque::new()),
            captured: Mutex::new(Vec::new()),
        })
    }

    fn reply(&self, text: &str, calls: Vec<Call>) {
        self.queue
            .lock()
            .unwrap()
            .push_back(GatedScript::Ready(Reply {
                sources: Vec::new(),
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: text.to_string(),
                calls,
            }));
    }

    fn gated_reply(&self, gate: Arc<Gate>, text: &str, calls: Vec<Call>) {
        self.queue.lock().unwrap().push_back(GatedScript::Gated(
            Reply {
                sources: Vec::new(),
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: text.to_string(),
                calls,
            },
            gate,
        ));
    }

    fn requests(&self) -> Vec<Request> {
        self.captured.lock().unwrap().clone()
    }
}

impl Model for GatedModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        _cancel: CancelToken,
        _emit: Arc<dyn Fn(mote::contracts::Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let script = self
            .queue
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected model attempt: {:?}", req.input));
        self.captured.lock().unwrap().push((*req).clone());
        Box::pin(async move {
            match script {
                GatedScript::Ready(reply) => Ok(reply),
                GatedScript::Gated(reply, gate) => {
                    gate.wait().await;
                    Ok(reply)
                }
            }
        })
    }
}

/// The parent fixture's headless is typed to `QueueModel`; build the
/// same configuration directly for the gated model.
fn gated_headless(fx: &Fixture, model: Arc<GatedModel>) -> Arc<PersistentHeadless> {
    let observe: mote::contracts::Observe = Arc::new(|_turn, _event| {});
    Arc::new(PersistentHeadless::new(PersistentConfig {
        init: Some(super::jsonl::init_quiet(&fx.store_root, None)),
        home: Some(fx.home.clone()),
        store_root: fx.store_root.clone(),
        directory: fx.work.clone(),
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

#[tokio::test]
async fn terminal_interrupt_resumes_without_replay_and_ticks_commit_nothing() {
    let fx = Fixture::new();
    fx.write("work/README.md", TYPO_CONTENT);
    let explanation_gate = Gate::new();
    let model = GatedModel::new();
    model.reply(
        "",
        vec![scripted_call("c1", "read", json!({ "path": "README.md" }))],
    );
    model.reply(
        "",
        vec![scripted_call(
            "c2",
            "edit",
            json!({ "path": "README.md", "old": "teh", "new": "the" }),
        )],
    );
    // The explanation attempt parks behind the gate: the turn is
    // active, both calls are already saved with outcomes, and the
    // spinner must be able to tick without committing anything.
    model.gated_reply(explanation_gate.clone(), "Explained (gated).", vec![]);
    model.reply("still here after interrupt", vec![]);

    let hl = gated_headless(&fx, model.clone());
    within(hl.create("s1")).await.unwrap();

    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let trace = sink.trace_handle();
    let input = SharedQueueInput::new();
    // Manual ticks only: the loop's own spinner interval is parked
    // far beyond the deadlock guard, so every live redraw between
    // the snapshots below comes from an explicit `Tick` input and
    // the trace counts are exact and reproducible.
    let manual_tick_config = LoopConfig {
        width: 80,
        height: 24,
        tick_interval: Duration::from_secs(3_600),
    };
    let handle = tokio::spawn(run_terminal(
        Arc::clone(&hl),
        input.clone(),
        sink,
        clock,
        manual_tick_config,
    ));
    for event in prompt_events(README_PROMPT) {
        input.push(event);
    }
    // Wait until the gate is parked AND both calls are settled on
    // the live grouped rows, so the tick comparison below cannot
    // race a late Accepted print. With tool-group ownership the
    // group stays live until visible assistant text or turn end:
    // the gated attempt emits no preview text before its gate, so
    // nothing closes the group here and the edit outcome must be
    // visible live while still uncommitted.
    wait_for(|| {
        explanation_gate.started.load(Ordering::SeqCst)
            && latest_live_contains(&trace, "README.md")
            && latest_live_contains(&trace, "- teh")
            && latest_live_contains(&trace, "+ the")
    })
    .await;
    assert!(
        !committed_lines(&trace)
            .iter()
            .any(|line| line.contains("+ the") || line.contains("- teh")),
        "edit diff must stay uncommitted while the group is live: {:?}",
        committed_lines(&trace)
    );
    let committed_before_ticks = committed_lines(&trace);
    assert!(
        committed_before_ticks
            .iter()
            .any(|line| line.contains(README_PROMPT)),
        "prompt committed before the gate: {committed_before_ticks:?}"
    );
    let live_before = live_write_count(&trace);
    let (committed_writes_before, committed_lines_before, _, live_lines_before) =
        trace_counts(&trace);
    for _ in 0..3 {
        input.push(InputEvent::Tick);
    }
    wait_for(|| live_write_count(&trace) >= live_before + 3).await;
    let (committed_writes_after, committed_lines_after, live_writes_after, live_lines_after) =
        trace_counts(&trace);
    eprintln!(
        "[spinner-trace] before_ticks committed_writes={committed_writes_before} \
         committed_lines={committed_lines_before} live_writes={live_before} \
         live_lines={live_lines_before}; after_3_manual_ticks \
         committed_writes={committed_writes_after} committed_lines={committed_lines_after} \
         live_writes={live_writes_after} live_lines={live_lines_after}"
    );
    assert_eq!(
        live_writes_after,
        live_before + 3,
        "exactly one live redraw per manual spinner tick"
    );
    assert_eq!(
        (committed_writes_after, committed_lines_after),
        (committed_writes_before, committed_lines_before),
        "spinner ticks committed zero writes and zero lines"
    );
    assert_eq!(
        committed_lines(&trace),
        committed_before_ticks,
        "spinner ticks redrew live frames but committed zero rows"
    );

    // Ctrl-C interrupts the active turn; the saved call group keeps
    // exactly one outcome per call and the edit is not replayed.
    // Gate on the LIVE interruption reaching the core — observable
    // as the `interrupted` status in the trace — not merely on the
    // headless going idle: until the core processes
    // `LiveEvent::Interrupted` it still holds the dead turn active,
    // and an Enter sent in that window would steer the dead turn
    // instead of submitting a fresh prompt.
    input.push(InputEvent::InterruptKey);
    wait_for(|| !hl.is_busy() && trace_contains(&trace, "interrupted")).await;
    let interrupted = session_records(&fx.store_root, "s1.jsonl");
    let kinds: Vec<&str> = interrupted
        .iter()
        .map(|r| r["entry"]["kind"].as_str().expect("entry kind"))
        .collect();
    assert_eq!(
        &kinds[..5],
        ["user", "assistant", "tool", "assistant", "tool"],
        "saved group intact at interrupt: {interrupted:?}"
    );
    assert_eq!(outcomes_named(&interrupted, "c1").len(), 1);
    assert_eq!(outcomes_named(&interrupted, "c2").len(), 1);
    assert!(
        interrupted
            .iter()
            .all(|record| !record.to_string().contains("gated")),
        "the interrupted preview never landed: {interrupted:?}"
    );
    // Interruption closes the live group: on turn end the tracker
    // commits its rows once, in order, before the interrupted
    // status renders. Wait for that commit to reach the trace
    // (session idleness alone can race the frontend), then check
    // the group and both outcomes landed exactly once and the
    // gated explanation never committed.
    wait_for(|| {
        committed_lines(&trace)
            .iter()
            .any(|line| line.contains("+ the"))
    })
    .await;
    let committed_at_interrupt = committed_lines(&trace);
    eprintln!("[spinner-trace] committed_at_interrupt={committed_at_interrupt:?}");
    let count_containing = |needle: &str| {
        committed_at_interrupt
            .iter()
            .filter(|line| line.contains(needle))
            .count()
    };
    let read_rows = committed_at_interrupt
        .iter()
        .filter(|line| line.contains("read") && line.contains("README.md"))
        .count();
    let edit_rows = committed_at_interrupt
        .iter()
        .filter(|line| line.contains("edit") && line.contains("README.md"))
        .count();
    assert_eq!(
        read_rows, 1,
        "read summary committed exactly once on interrupt: {committed_at_interrupt:?}"
    );
    assert_eq!(
        edit_rows, 1,
        "edit summary committed exactly once on interrupt: {committed_at_interrupt:?}"
    );
    assert_eq!(
        count_containing("- teh"),
        1,
        "removed edit line committed exactly once on interrupt: {committed_at_interrupt:?}"
    );
    assert_eq!(
        count_containing("+ the"),
        1,
        "added edit line committed exactly once on interrupt: {committed_at_interrupt:?}"
    );
    assert_eq!(
        count_containing("Explained (gated)."),
        0,
        "gated explanation never committed: {committed_at_interrupt:?}"
    );
    let read_at = committed_at_interrupt
        .iter()
        .position(|line| line.contains("read") && line.contains("README.md"))
        .expect("read summary committed on interrupt");
    let edit_at = committed_at_interrupt
        .iter()
        .position(|line| line.contains("edit") && line.contains("README.md"))
        .expect("edit summary committed on interrupt");
    let added_at = committed_at_interrupt
        .iter()
        .position(|line| line.contains("+ the"))
        .expect("added edit line committed on interrupt");
    assert!(
        read_at < edit_at && edit_at < added_at,
        "group rows remain in call and diff order: read@{read_at} edit@{edit_at} added@{added_at}"
    );

    // Resume in the same terminal: one fresh attempt, no replay of
    // either call, and the file stays fixed exactly once.
    for event in prompt_events("after recovery") {
        input.push(event);
    }
    wait_for(|| !hl.is_busy() && hl.confirmed_through() >= 6).await;
    assert_eq!(model.requests().len(), 4, "one attempt per scripted reply");
    let committed_before_quit = committed_lines(&trace);
    let outcome = within(finish_terminal(input, handle)).await;
    outcome.unwrap_or_else(|fault| panic!("terminal run failed: {fault:?}"));

    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(outcomes_named(&records, "c1").len(), 1, "c1 never replayed");
    assert_eq!(outcomes_named(&records, "c2").len(), 1, "c2 never replayed");
    assert!(
        records
            .iter()
            .any(|r| r["entry"]["reply"]["text"] == json!("still here after interrupt")),
        "post-interrupt turn landed: {records:?}"
    );
    assert_eq!(
        std::fs::read_to_string(fx.work.join("README.md")).unwrap(),
        FIXED_CONTENT,
        "edit landed exactly once across interrupt/resume"
    );
    assert_eq!(
        committed_lines(&trace),
        committed_before_quit,
        "quit and teardown commit no extra rows"
    );
    within(hl.shutdown()).await;
}

/// Lines of the newest live frame (what the user sees above the terminal's
/// committed history, including the queue rows and the composer).
fn latest_live_lines(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> Vec<String> {
    trace
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|entry| entry.kind == WriteKind::Live)
        .map(|entry| entry.lines.clone())
        .unwrap_or_default()
}

/// Wait until the newest live frame shows `needle`. On timeout the panic
/// names the frame that was on screen instead of only the guard.
async fn wait_live_shows(trace: &Arc<Mutex<Vec<TraceEntry>>>, needle: &str) {
    let seen = tokio::time::timeout(super::DEADLOCK, async {
        while !latest_live_contains(trace, needle) {
            tokio::task::yield_now().await;
        }
    })
    .await;
    if seen.is_err() {
        panic!(
            "never saw {needle:?} in the live frame: {:?}",
            latest_live_lines(trace)
        );
    }
}

/// Two steering messages (one multi-line) and an unsent draft, then a stop
/// key. The steering the turn never delivered returns to the composer ahead
/// of the draft, the queue rows go, and nothing is sent by itself.
async fn steering_returns_to_composer_when_the_turn_stops(stop: InputEvent) {
    let fx = Fixture::new();
    let gate = Gate::new();
    let model = GatedModel::new();
    model.gated_reply(gate.clone(), "never shown", vec![]);
    let hl = gated_headless(&fx, model.clone());
    within(hl.create("s1")).await.unwrap();

    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let trace = sink.trace_handle();
    let input = SharedQueueInput::new();
    let handle = tokio::spawn(run_terminal(
        Arc::clone(&hl),
        input.clone(),
        sink,
        clock,
        loop_config(),
    ));
    for event in prompt_events("start the work") {
        input.push(event);
    }
    wait_for(|| gate.started.load(Ordering::SeqCst)).await;
    input.push(InputEvent::Paste("first correction".to_string()));
    input.push(InputEvent::Enter);
    wait_live_shows(&trace, "first correction").await;
    input.push(InputEvent::Paste("second\n  line".to_string()));
    input.push(InputEvent::Enter);
    wait_live_shows(&trace, "second").await;
    for event in typed_events("draft") {
        input.push(event);
    }
    wait_live_shows(&trace, "draft").await;

    input.push(stop);
    wait_for(|| !hl.is_busy() && trace_contains(&trace, "interrupted")).await;
    wait_for(|| {
        let lines = latest_live_lines(&trace);
        !lines
            .iter()
            .any(|line| line.contains("⧗") || line.contains("↳"))
            && lines.iter().any(|line| line.contains("first correction"))
    })
    .await;
    let frame = latest_live_lines(&trace);
    eprintln!("[steering-return] live frame after stop: {frame:?}");
    // The restored messages come first, in send order, and the draft typed
    // since follows them in the composer.
    let at = |needle: &str| {
        frame
            .iter()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("{needle:?} missing from the composer: {frame:?}"))
    };
    let (first, second, draft) = (at("first correction"), at("second"), at("draft"));
    assert!(
        first < second && second < draft,
        "restored text precedes the draft in order: {frame:?}"
    );

    assert_eq!(
        model.requests().len(),
        1,
        "restored steering is not sent by itself"
    );
    let records = session_records(&fx.store_root, "s1.jsonl");
    assert!(
        records
            .iter()
            .all(|record| !record.to_string().contains("first correction")),
        "undelivered steering is never recorded: {records:?}"
    );
    within(finish_terminal(input, handle))
        .await
        .unwrap_or_else(|fault| panic!("terminal run failed: {fault:?}"));
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn terminal_escape_returns_undelivered_steering_to_composer() {
    steering_returns_to_composer_when_the_turn_stops(InputEvent::Escape).await;
}

#[tokio::test]
async fn terminal_ctrl_c_returns_undelivered_steering_to_composer() {
    steering_returns_to_composer_when_the_turn_stops(InputEvent::InterruptKey).await;
}

// ---------------------------------------------------------------------------
// True shutdown + reopen: a saved call group whose outcomes were
// never saved is recovered exactly once on reopen (mirroring
// `unmatched_tail_recovered_exactly_once_without_replay` in
// extensions_storage), and the next prompt goes through a fresh
// real terminal over a fresh headless. Nothing is replayed: the
// ghost edit never lands and recovery consumes no model attempt.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn terminal_reopen_after_true_shutdown_recovers_missing_saved_result_without_replay() {
    const ALPHA: &str = "alpha-readme-content\n";
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);

    // Phase 1: a settled turn driven through a real terminal, then
    // a genuine quit and headless shutdown — no in-memory state is
    // carried into phase 2.
    let first_model = QueueModel::new();
    first_model.reply("settled", vec![]);
    let hl1 = fx.headless(first_model.clone(), None);
    within(hl1.create("s1")).await.unwrap();
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let input = SharedQueueInput::new();
    let handle = tokio::spawn(run_terminal(
        Arc::clone(&hl1),
        input.clone(),
        sink,
        clock,
        loop_config(),
    ));
    for event in prompt_events("first") {
        input.push(event);
    }
    wait_for(|| hl1.confirmed_through() == 2 && !hl1.is_busy()).await;
    let outcome = within(finish_terminal(input, handle)).await;
    outcome.unwrap_or_else(|fault| panic!("phase-1 terminal run failed: {fault:?}"));
    within(hl1.shutdown()).await;
    assert_eq!(first_model.requests().len(), 1);

    // Simulate the crash the recovery exists for: an assistant
    // call group (pos 3) was saved, but neither outcome ever was.
    // If recovery replayed the group, ghost-2's edit would turn
    // "alpha-..." into "blpha-...".
    let ghost = json!({
        "pos": 3,
        "entry": { "kind": "assistant", "reply": { "text": "", "calls": [
            { "id": "ghost-1", "name": "read", "args": "{\"path\":\"README.md\"}" },
            { "id": "ghost-2", "name": "edit", "args": "{\"path\":\"README.md\",\"old\":\"a\",\"new\":\"b\"}" }
        ] } }
    });
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(fx.store_root.join("s1.jsonl"))
            .unwrap();
        writeln!(file, "{ghost}").unwrap();
    }

    // Phase 2: a brand-new headless over the same store/work dirs.
    // Its queue holds exactly one reply — for the post-recovery
    // terminal prompt — so any replay attempt would either consume
    // it wrongly or panic on an unexpected attempt.
    let reopened_model = QueueModel::new();
    reopened_model.reply("still-alive after reopen", vec![]);
    let hl2 = fx.headless(reopened_model.clone(), None);
    within(hl2.resume("s1")).await.unwrap();
    assert_eq!(
        hl2.last_recovery(),
        vec![4, 5],
        "recovery appended exactly the two missing outcomes"
    );
    assert!(
        reopened_model.requests().is_empty(),
        "recovery consumed no model attempt"
    );
    let recovered = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(
        recovered.len(),
        5,
        "history through recovery: {recovered:?}"
    );
    for id in ["ghost-1", "ghost-2"] {
        let found = outcomes_named(&recovered, id);
        assert_eq!(found.len(), 1, "{id} resolved exactly once");
        assert_eq!(
            found[0]["entry"]["outcome"]["status"],
            json!("unresolved"),
            "{id} outcome is the recorded unresolved recovery outcome"
        );
    }
    assert_eq!(
        std::fs::read_to_string(fx.work.join("README.md")).unwrap(),
        ALPHA,
        "ghost edit never replayed during recovery"
    );

    // A second open appends nothing again: recovery is exactly-once.
    within(hl2.reload()).await.unwrap();
    assert!(
        hl2.last_recovery().is_empty(),
        "second open recovered nothing"
    );
    assert_eq!(
        outcomes_named(&session_records(&fx.store_root, "s1.jsonl"), "ghost-1").len(),
        1
    );
    assert!(reopened_model.requests().is_empty());

    // The next prompt goes through a fresh real terminal (new sink,
    // new input queue) over the reopened headless.
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let trace = sink.trace_handle();
    let input = SharedQueueInput::new();
    let handle = tokio::spawn(run_terminal(
        Arc::clone(&hl2),
        input.clone(),
        sink,
        clock,
        loop_config(),
    ));
    for event in prompt_events("after recovery") {
        input.push(event);
    }
    wait_for(|| hl2.confirmed_through() >= 7 && !hl2.is_busy()).await;
    assert_eq!(
        reopened_model.requests().len(),
        1,
        "exactly one attempt ran after reopen: the post-recovery prompt"
    );
    let outcome = within(finish_terminal(input, handle)).await;
    outcome.unwrap_or_else(|fault| panic!("phase-2 terminal run failed: {fault:?}"));

    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(
        records.len(),
        7,
        "recovered history plus one turn: {records:?}"
    );
    for id in ["ghost-1", "ghost-2"] {
        let found = outcomes_named(&records, id);
        assert_eq!(found.len(), 1, "{id} still resolved exactly once");
        assert_eq!(found[0]["entry"]["outcome"]["status"], json!("unresolved"));
    }
    assert_eq!(
        std::fs::read_to_string(fx.work.join("README.md")).unwrap(),
        ALPHA,
        "ghost edit never replayed, before or after the new turn"
    );
    assert!(
        records
            .iter()
            .any(|r| r["entry"]["reply"]["text"] == json!("still-alive after reopen")),
        "post-recovery turn landed: {records:?}"
    );
    let committed = committed_lines(&trace);
    assert_eq!(
        committed
            .iter()
            .filter(|line| line.contains("after recovery"))
            .count(),
        1,
        "post-recovery prompt printed exactly once in the fresh terminal: {committed:?}"
    );
    assert!(
        committed
            .iter()
            .any(|line| line.contains("still-alive after reopen")),
        "post-recovery reply printed: {committed:?}"
    );
    reopened_model.check_exhausted();
    within(hl2.shutdown()).await;
}

// ---------------------------------------------------------------------------
// Overflow, stale pages, expanded resize: real TerminalCore sequences.
// ---------------------------------------------------------------------------

fn snapshot(session: &str, through: u64) -> Snapshot {
    Snapshot {
        ended_undelivered: None,
        session: Some(session.to_string()),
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
    }
}

fn user_record(pos: u64, text: &str) -> Record {
    Record {
        pos,
        entry: Entry::User(text.to_string()),
    }
}

fn commit_lines(effects: &[Effect]) -> Vec<String> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Commit(lines) => Some(lines.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn first_page(effects: &[Effect]) -> PageToken {
    effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Page(token) => Some(token.clone()),
            _ => None,
        })
        .expect("a page request")
}

#[test]
fn overflow_reattach_discards_stale_catchup_and_prints_only_unseen() {
    let mut core = TerminalCore::new(80, 24);
    let effects = core.on_attached(snapshot("s1", 3));
    let initial_token = first_page(&effects);
    assert_eq!(initial_token.purpose, PagePurpose::CatchUp);
    let effects = core.on_page(
        initial_token.clone(),
        Ok(Page {
            records: vec![
                user_record(1, "one"),
                user_record(2, "two"),
                user_record(3, "three"),
            ],
            next: None,
        }),
    );
    let printed: Vec<String> = commit_lines(&effects);
    assert!(printed.iter().any(|line| line.contains("one")));
    assert_eq!(core.printed_through(&Some("s1".to_string())), 3);

    // The subscription overflows: re-acquire snapshot + receiver.
    assert_eq!(
        core.on_live(mote::contracts::LiveEvent::Overflow),
        vec![Effect::Attach]
    );
    let effects = core.on_attached(snapshot("s1", 5));
    let resume_token = first_page(&effects);
    assert_eq!(resume_token.cursor, 4, "resume after last printed entry");
    assert_eq!(resume_token.through, 5);
    assert!(
        commit_lines(&effects).is_empty(),
        "reattach recommits nothing"
    );

    // A late reply to the pre-overflow page (stale boundary) is
    // discarded whole — applied or not, it can never double-print.
    let effects = core.on_page(
        initial_token,
        Ok(Page {
            records: vec![user_record(1, "one"), user_record(2, "two")],
            next: None,
        }),
    );
    assert!(effects.is_empty(), "stale catch-up page discarded");

    let effects = core.on_page(
        resume_token,
        Ok(Page {
            records: vec![user_record(4, "four"), user_record(5, "five")],
            next: None,
        }),
    );
    let printed: Vec<String> = commit_lines(&effects);
    assert!(printed.iter().any(|line| line.contains("four")));
    assert!(printed.iter().any(|line| line.contains("five")));
    assert!(
        printed.iter().all(|line| !line.contains("one")),
        "already-printed rows are never committed again: {printed:?}"
    );
    assert_eq!(core.printed_through(&Some("s1".to_string())), 5);
}
