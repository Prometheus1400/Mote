//! Metadata-only execution tracing: span ancestry, fields, outcomes and
//! save/persistence boundaries. Uses deterministic fakes only (no model,
//! network, filesystem or real credentials).

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use tokio::sync::mpsc;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::NoSubscriber;
use tracing::{Dispatch, Event as TraceEvent, Instrument};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::{Layer, Registry};

use mote::agent::model_retry::RetryPolicy;
use mote::agent::turn_loop::{LoopHooks, run_with};
use mote::contracts::{
    Call, CancelToken, Definition, DirectModel, DirectRequest, Event, Fault, ForkRequest,
    HistoryView, Limits, Message, Model, ModelError, OpenedSession, Outcome, Pending, Pos, Prepare,
    Preview, Record as SessionRecord, Reply, Request, ResultOf, SessionBackend, SessionDescriptor,
    Status, Stop, ToolContext, Tools, Usage,
};
use mote::providers::effort::EffortSupport;
use mote::providers::{
    ConnectionKind, Credential, CredentialSource, DecodeSession, EncodedRequest, ProviderClient,
    ProviderDecoder, ResolvedModel, SessionUpdate, StaticCatalog, StaticCredentialSource,
    Transport, TransportError, TransportRequest, TransportResponse,
};
use mote::session::{self, Session};
use mote::tools::CheckedTools;

// ---------------------------------------------------------------------------
// Deterministic trace capture subscriber.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct CapturedSpan {
    id: u64,
    name: String,
    target: String,
    level: String,
    parent: Option<u64>,
    fields: BTreeMap<String, String>,
    closed: bool,
}

#[derive(Clone, Debug)]
struct CapturedEvent {
    name: String,
    target: String,
    level: String,
    parent: Option<u64>,
    fields: BTreeMap<String, String>,
}

#[derive(Default)]
struct Capture {
    spans: Vec<CapturedSpan>,
    events: Vec<CapturedEvent>,
}

impl Capture {
    fn spans_named(&self, name: &str) -> Vec<&CapturedSpan> {
        self.spans.iter().filter(|s| s.name == name).collect()
    }

    fn events_named(&self, name: &str) -> Vec<&CapturedEvent> {
        self.events.iter().filter(|e| e.name == name).collect()
    }

    fn spans_with_field(&self, name: &str, key: &str, value: &str) -> Vec<&CapturedSpan> {
        self.spans_named(name)
            .into_iter()
            .filter(|s| s.fields.get(key).is_some_and(|v| v == value))
            .collect()
    }

    fn events_with_field(&self, name: &str, key: &str, value: &str) -> Vec<&CapturedEvent> {
        self.events_named(name)
            .into_iter()
            .filter(|e| e.fields.get(key).is_some_and(|v| v == value))
            .collect()
    }

    fn span_ancestors(&self, id: u64) -> Vec<&CapturedSpan> {
        let mut out = Vec::new();
        let mut current = Some(id);
        while let Some(id) = current {
            let Some(span) = self.spans.iter().find(|s| s.id == id) else {
                break;
            };
            out.push(span);
            current = span.parent;
        }
        out
    }

    fn event_ancestors(&self, event: &CapturedEvent) -> Vec<&CapturedSpan> {
        let mut out = Vec::new();
        let mut current = event.parent;
        while let Some(id) = current {
            let Some(span) = self.spans.iter().find(|s| s.id == id) else {
                break;
            };
            out.push(span);
            current = span.parent;
        }
        out
    }

    fn ancestor_names<'a>(&'a self, span: &CapturedSpan) -> Vec<&'a str> {
        self.span_ancestors(span.id)
            .into_iter()
            .map(|s| s.name.as_str())
            .collect()
    }

    fn event_index(&self, name: &str) -> usize {
        self.events
            .iter()
            .position(|e| e.name == name)
            .unwrap_or_else(|| panic!("missing event {name}"))
    }

    fn event_index_where(&self, name: &str, key: &str, value: &str) -> usize {
        self.events
            .iter()
            .position(|e| e.name == name && e.fields.get(key).is_some_and(|v| v == value))
            .unwrap_or_else(|| panic!("missing event {name} where {key}={value}"))
    }

    fn rendered(&self) -> String {
        let mut out = String::new();
        for span in &self.spans {
            out.push_str(&format!(
                "span {} {} {} {:?}\n",
                span.name, span.target, span.level, span.fields
            ));
        }
        for event in &self.events {
            out.push_str(&format!(
                "event {} {} {} {:?}\n",
                event.name, event.target, event.level, event.fields
            ));
        }
        out
    }

    fn assert_no_text(&self, needle: &str) {
        let rendered = self.rendered();
        assert!(
            !rendered.contains(needle),
            "sensitive text {needle:?} leaked into trace:\n{rendered}"
        );
    }
}

#[derive(Default)]
struct FieldVisitor {
    fields: BTreeMap<String, String>,
}

impl Visit for FieldVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.fields
            .insert(field.name().to_string(), format!("{value:?}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.fields
            .insert(field.name().to_string(), value.to_string());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.fields
            .insert(field.name().to_string(), value.to_string());
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.fields
            .insert(field.name().to_string(), value.to_string());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.fields
            .insert(field.name().to_string(), value.to_string());
    }
}

struct CaptureSubscriber {
    capture: Arc<Mutex<Capture>>,
}

/// Make `tracing` ask every subscriber about a new trace point.
///
/// It remembers for the whole process whether a trace point is on. While there
/// is one subscriber, it asks only the thread that reaches the point first. That
/// can be another test, which has none, and the point is then off for the test
/// that captures too. With these two there is never only one.
fn keep_trace_points_on() {
    static OTHERS: LazyLock<[Dispatch; 2]> =
        LazyLock::new(|| [(); 2].map(|()| Dispatch::new(NoSubscriber::new())));
    LazyLock::force(&OTHERS);
}

impl CaptureSubscriber {
    fn install() -> (Arc<Mutex<Capture>>, tracing::subscriber::DefaultGuard) {
        keep_trace_points_on();
        let capture = Arc::new(Mutex::new(Capture::default()));
        let subscriber = Registry::default().with(CaptureSubscriber {
            capture: Arc::clone(&capture),
        });
        let guard = tracing::subscriber::set_default(subscriber);
        (capture, guard)
    }
}

impl Layer<Registry> for CaptureSubscriber {
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, Registry>) {
        let meta = attrs.metadata();
        let parent = if attrs.is_root() {
            None
        } else if let Some(parent) = attrs.parent() {
            Some(parent.into_u64())
        } else {
            ctx.current_span().id().map(Id::into_u64)
        };
        let mut visitor = FieldVisitor::default();
        attrs.record(&mut visitor);
        self.capture.lock().unwrap().spans.push(CapturedSpan {
            id: id.into_u64(),
            name: meta.name().to_string(),
            target: meta.target().to_string(),
            level: meta.level().to_string(),
            parent,
            fields: visitor.fields,
            closed: false,
        });
    }

    fn on_record(&self, span: &Id, values: &Record<'_>, _ctx: Context<'_, Registry>) {
        let mut visitor = FieldVisitor::default();
        values.record(&mut visitor);
        let mut capture = self.capture.lock().unwrap();
        if let Some(record) = capture.spans.iter_mut().find(|s| s.id == span.into_u64()) {
            record.fields.extend(visitor.fields);
        }
    }

    fn on_event(&self, event: &TraceEvent<'_>, ctx: Context<'_, Registry>) {
        let meta = event.metadata();
        let parent = if event.is_root() {
            None
        } else if let Some(parent) = event.parent() {
            Some(parent.into_u64())
        } else {
            ctx.current_span().id().map(Id::into_u64)
        };
        let mut visitor = FieldVisitor::default();
        event.record(&mut visitor);
        self.capture.lock().unwrap().events.push(CapturedEvent {
            name: meta.name().to_string(),
            target: meta.target().to_string(),
            level: meta.level().to_string(),
            parent,
            fields: visitor.fields,
        });
    }

    fn on_close(&self, id: Id, _ctx: Context<'_, Registry>) {
        if let Some(span) = self
            .capture
            .lock()
            .unwrap()
            .spans
            .iter_mut()
            .find(|s| s.id == id.into_u64())
        {
            span.closed = true;
        }
    }
}

// ---------------------------------------------------------------------------
// Deterministic fakes.
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct TestBackend {
    state: Arc<Mutex<BackendState>>,
}

struct BackendState {
    fail_from: Option<Pos>,
    gate: Option<tokio::sync::watch::Receiver<u64>>,
    arrived: Option<mpsc::UnboundedSender<Pos>>,
    records: Vec<SessionRecord>,
}

impl TestBackend {
    fn immediate() -> Arc<TestBackend> {
        Arc::new(TestBackend {
            state: Arc::new(Mutex::new(BackendState {
                fail_from: None,
                gate: None,
                arrived: None,
                records: Vec::new(),
            })),
        })
    }

    fn failing_from(pos: Pos) -> Arc<TestBackend> {
        let mut state = BackendState {
            fail_from: Some(pos),
            gate: None,
            arrived: None,
            records: Vec::new(),
        };
        state.fail_from = Some(pos);
        Arc::new(TestBackend {
            state: Arc::new(Mutex::new(state)),
        })
    }

    fn gated(
        gate: tokio::sync::watch::Receiver<u64>,
        arrived: mpsc::UnboundedSender<Pos>,
    ) -> Arc<TestBackend> {
        Arc::new(TestBackend {
            state: Arc::new(Mutex::new(BackendState {
                fail_from: None,
                gate: Some(gate),
                arrived: Some(arrived),
                records: Vec::new(),
            })),
        })
    }

    fn received(&self) -> Vec<Pos> {
        self.state
            .lock()
            .unwrap()
            .records
            .iter()
            .map(|r| r.pos)
            .collect()
    }
}

impl SessionBackend for TestBackend {
    fn list(&self) -> Pending<'_, ResultOf<Vec<SessionDescriptor>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn create(
        &self,
        id: &str,
        directory: &std::path::Path,
    ) -> Pending<'_, ResultOf<SessionDescriptor>> {
        let id = id.to_string();
        let directory = directory.to_path_buf();
        Box::pin(async move {
            Ok(SessionDescriptor {
                id,
                directory,
                ..SessionDescriptor::default()
            })
        })
    }

    fn open(&self, id: &str) -> Pending<'_, ResultOf<OpenedSession>> {
        let id = id.to_string();
        Box::pin(async move {
            Ok(OpenedSession {
                descriptor: SessionDescriptor {
                    id,
                    ..SessionDescriptor::default()
                },
            })
        })
    }

    fn read(
        &self,
        _id: &str,
        first: Pos,
        last: Pos,
    ) -> Pending<'_, ResultOf<mote::contracts::Page>> {
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let records: Vec<SessionRecord> = state
                .lock()
                .unwrap()
                .records
                .iter()
                .filter(|r| r.pos >= first && r.pos <= last)
                .cloned()
                .collect();
            Ok(mote::contracts::Page {
                records,
                next: None,
            })
        })
    }

    fn fork(&self, _req: ForkRequest) -> Pending<'_, ResultOf<SessionDescriptor>> {
        Box::pin(async { Err(Fault::Invalid("fork unsupported in test".into())) })
    }

    fn append(&self, record: SessionRecord) -> Pending<'_, ResultOf<Pos>> {
        let pos = record.pos;
        let state = Arc::clone(&self.state);
        let gate = {
            let mut state = state.lock().unwrap();
            state.records.push(record);
            if let Some(arrived) = &state.arrived {
                let _ = arrived.send(pos);
            }
            state.gate.clone()
        };
        // Constructed synchronously: its parent proves the writer built the
        // append future inside the originating save.record span.
        let span = tracing::debug_span!(target: "mote::test", "backend.append", pos = pos);
        Box::pin(
            async move {
                if let Some(mut gate) = gate {
                    loop {
                        if *gate.borrow() >= pos {
                            break;
                        }
                        if gate.changed().await.is_err() {
                            return Err(Fault::Save("gate closed".into()));
                        }
                    }
                }
                let fail = state
                    .lock()
                    .unwrap()
                    .fail_from
                    .is_some_and(|from| pos >= from);
                if fail {
                    return Err(Fault::Save("RAW_SECRET_SAVE_MESSAGE".into()));
                }
                Ok(pos)
            }
            .instrument(span),
        )
    }
}

fn opened(id: &str) -> OpenedSession {
    OpenedSession {
        descriptor: SessionDescriptor {
            id: id.to_string(),
            directory: PathBuf::from("/tmp"),
            ..SessionDescriptor::default()
        },
    }
}

fn open_session(id: &str, backend: Arc<TestBackend>) -> Session {
    open_session_observing(id, backend, Arc::new(|_, _| {}))
}

fn open_session_observing(
    id: &str,
    backend: Arc<TestBackend>,
    observe: mote::contracts::Observe,
) -> Session {
    session::start_backend(backend, id, &opened(id), observe, None)
}

struct FakePrepare {
    connection: String,
    model: String,
}

impl FakePrepare {
    fn new(connection: &str, model: &str) -> Arc<FakePrepare> {
        Arc::new(FakePrepare {
            connection: connection.to_string(),
            model: model.to_string(),
        })
    }
}

impl Prepare for FakePrepare {
    fn build<'a>(
        &'a self,
        _view: Arc<dyn HistoryView>,
        _through: Pos,
        tools: Vec<Definition>,
    ) -> Pending<'a, ResultOf<Request>> {
        let connection = self.connection.clone();
        let model = self.model.clone();
        Box::pin(async move {
            Ok(Request {
                web_search: false,
                effort: Default::default(),
                model,
                connection,
                input: vec![Message::Instruction("INSTRUCTION_SECRET".into())],
                tools,
            })
        })
    }
}

enum Script {
    Reply(Reply),
    Fail(ModelError),
}

struct ScriptModel {
    steps: Mutex<VecDeque<Script>>,
}

impl ScriptModel {
    fn new(steps: Vec<Script>) -> Arc<ScriptModel> {
        Arc::new(ScriptModel {
            steps: Mutex::new(steps.into()),
        })
    }
}

impl Model for ScriptModel {
    fn attempt(
        &self,
        _req: Arc<Request>,
        _cancel: CancelToken,
        _emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let step = self.steps.lock().unwrap().pop_front();
        Box::pin(async move {
            match step {
                Some(Script::Reply(reply)) => Ok(reply),
                Some(Script::Fail(error)) => Err(error),
                None => Err(ModelError::with_code(
                    Stop::Failed,
                    "script_exhausted",
                    "script exhausted",
                )),
            }
        })
    }
}

fn reply(text: &str, calls: Vec<Call>) -> Reply {
    Reply {
        text: text.to_string(),
        thinking: String::new(),
        sources: Vec::new(),
        effort: None,
        replay: None,
        calls,
        usage: Some(Usage {
            input_tokens: Some(120),
            output_tokens: Some(30),
            cached_tokens: Some(10),
            reasoning_tokens: Some(4),
            total_tokens: Some(150),
        }),
        metadata: None,
    }
}

fn call(id: &str, name: &str) -> Call {
    Call {
        id: id.to_string(),
        name: name.to_string(),
        args: "{}".to_string(),
    }
}

struct FakeTools {
    defs: Vec<Definition>,
}

impl FakeTools {
    fn new(names: &[&str]) -> Arc<FakeTools> {
        Arc::new(FakeTools {
            defs: names
                .iter()
                .map(|name| Definition::new(*name, r#"{"type":"object"}"#))
                .collect(),
        })
    }
}

impl Tools for FakeTools {
    fn definitions(&self) -> Vec<Definition> {
        self.defs.clone()
    }

    fn run(&self, call: Call) -> Pending<'_, Outcome> {
        Box::pin(async move {
            Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id,
                status: Status::Succeeded,
                content: "ok".to_string(),
            }
        })
    }
}

fn checked_tools(inner: Arc<dyn Tools>) -> Arc<CheckedTools> {
    Arc::new(CheckedTools::new(
        inner,
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
    ))
}

async fn wait_accepted(rx: &mut mpsc::UnboundedReceiver<Event>, pos: u64) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await.expect("observe channel closed") {
                Event::Accepted(found) if found == pos => return,
                _ => {}
            }
        }
    })
    .await
    .expect("accepted event never arrived");
}

// ---------------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
#[expect(
    clippy::too_many_lines,
    reason = "one gated writer and subscriber capture show both span ancestry and whether the final acknowledgement precedes persisted completion"
)]
async fn turn_model_tool_save_ancestry_and_persisted_completion_order() {
    let (capture, _guard) = CaptureSubscriber::install();
    let (target_tx, target_rx) = tokio::sync::watch::channel(0u64);
    let (arrived_tx, mut arrived_rx) = mpsc::unbounded_channel();
    let backend = TestBackend::gated(target_rx, arrived_tx);
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let observe: mote::contracts::Observe = Arc::new(move |_, event| {
        let _ = event_tx.send(event);
    });
    let session = open_session_observing("session-ack", backend.clone(), observe);
    let model = ScriptModel::new(vec![
        Script::Reply(reply("", vec![call("call-1", "echo")])),
        Script::Reply(reply("done", Vec::new())),
    ]);
    let tools: Arc<dyn Tools> = checked_tools(FakeTools::new(&["echo"]));
    let prepare: Arc<dyn Prepare> = FakePrepare::new("conn-alpha", "model-alpha");
    let hooks = LoopHooks::new(prepare);
    let (_, through, turn) = session.submit("prompt".to_string().into()).await.unwrap();
    let run = tokio::spawn(run_with(turn, through, model, tools, hooks));

    // The prompt and the reply are accepted, but the store has not confirmed
    // anything yet.
    wait_accepted(&mut event_rx, 2).await;
    assert!(
        arrived_rx.recv().await.is_some(),
        "prompt write never arrived"
    );
    let unfinished = |saving: usize| {
        let cap = capture.lock().unwrap();
        assert!(
            cap.events_named("turn.completed").is_empty(),
            "persisted completion reported before store acknowledgement:\n{}",
            cap.rendered()
        );
        let save_records = cap.spans_named("save.record");
        assert!(
            save_records.len() <= saving,
            "unexpected confirmed records while store is gated"
        );
    };
    unfinished(1);

    // The call waits for the reply to be saved. Confirm that much, so that its
    // result and the answer are accepted while their saves are still held.
    target_tx.send_replace(2);
    wait_accepted(&mut event_rx, 4).await;
    unfinished(3);

    target_tx.send_replace(4);
    let result = tokio::time::timeout(Duration::from_secs(5), run)
        .await
        .expect("loop did not finish")
        .expect("loop task panicked");
    assert_eq!(result, Ok(()));
    session.shutdown().await.unwrap();
    // The writer may have already existed; wait until every record write was received.
    for _ in 1..=4 {
        let _ = arrived_rx.try_recv();
    }
    assert_eq!(backend.received(), vec![1, 2, 3, 4]);

    let cap = capture.lock().unwrap();
    let turn_spans = cap.spans_named("turn");
    assert_eq!(turn_spans.len(), 1, "one persisted turn span expected");
    let turn_span = turn_spans[0];
    assert_eq!(turn_span.fields.get("session_id").unwrap(), "session-ack");
    assert_eq!(turn_span.fields.get("turn_id").unwrap(), "1");
    assert_eq!(turn_span.fields.get("outcome").unwrap(), "completed");

    let loop_spans = cap.spans_named("loop");
    assert_eq!(loop_spans.len(), 1);
    assert_eq!(
        cap.ancestor_names(loop_spans[0]),
        ["loop", "turn", "session"]
    );
    assert_eq!(loop_spans[0].parent, Some(turn_span.id));

    let steps = cap.spans_named("step");
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0].fields.get("step").unwrap(), "1");
    assert_eq!(steps[0].fields.get("through").unwrap(), "1");
    assert_eq!(steps[1].fields.get("step").unwrap(), "2");
    assert_eq!(steps[1].fields.get("outcome").unwrap(), "completed");
    assert_eq!(
        cap.ancestor_names(steps[0]),
        ["step", "loop", "turn", "session"]
    );
    assert_eq!(steps[0].parent, Some(loop_spans[0].id));

    let prepares = cap.spans_named("prepare");
    assert_eq!(prepares.len(), 2);
    for (prepare, step) in prepares.iter().zip(&steps) {
        assert_eq!(prepare.fields.get("messages").unwrap(), "1");
        assert_eq!(prepare.fields.get("tools").unwrap(), "2");
        assert_eq!(prepare.fields.get("outcome").unwrap(), "ready");
        assert_eq!(prepare.parent, Some(step.id));
    }

    let attempts = cap.spans_named("model.attempt");
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0].fields.get("step").unwrap(), "1");
    assert_eq!(attempts[0].fields.get("attempt").unwrap(), "1");
    assert_eq!(attempts[0].fields.get("connection").unwrap(), "conn-alpha");
    assert_eq!(attempts[0].fields.get("model").unwrap(), "model-alpha");
    assert_eq!(attempts[0].fields.get("outcome").unwrap(), "ok");
    assert_eq!(attempts[0].fields.get("calls").unwrap(), "1");
    assert_eq!(attempts[0].fields.get("input_tokens").unwrap(), "120");
    assert_eq!(attempts[0].fields.get("output_tokens").unwrap(), "30");
    assert_eq!(attempts[0].fields.get("cached_tokens").unwrap(), "10");
    assert_eq!(attempts[0].fields.get("reasoning_tokens").unwrap(), "4");
    assert_eq!(attempts[0].parent, Some(steps[0].id));
    assert_eq!(attempts[1].parent, Some(steps[1].id));

    let tool_spans = cap.spans_named("tool");
    assert_eq!(tool_spans.len(), 1);
    let tool_span = tool_spans[0];
    assert_eq!(tool_span.fields.get("call_id").unwrap(), "call-1");
    assert_eq!(tool_span.fields.get("parent_call_id").unwrap(), "");
    assert_eq!(tool_span.fields.get("tool").unwrap(), "echo");
    assert_eq!(tool_span.fields.get("source").unwrap(), "native");
    assert_eq!(tool_span.fields.get("outcome").unwrap(), "succeeded");
    assert_eq!(tool_span.fields.get("dispatched").unwrap(), "true");
    assert_eq!(tool_span.parent, Some(steps[0].id));
    assert_eq!(
        cap.ancestor_names(tool_span),
        ["tool", "step", "loop", "turn", "session"]
    );

    let save_spans = cap.spans_named("save.record");
    assert_eq!(save_spans.len(), 4, "one save span per record");
    let positions: Vec<&str> = save_spans
        .iter()
        .map(|s| s.fields.get("pos").unwrap().as_str())
        .collect();
    assert_eq!(positions, ["1", "2", "3", "4"]);
    for span in &save_spans {
        assert_eq!(span.fields.get("session_id").unwrap(), "session-ack");
        assert_eq!(span.fields.get("turn_id").unwrap(), "1");
        assert_eq!(span.fields.get("outcome").unwrap(), "confirmed");
        assert_eq!(span.parent, Some(turn_span.id));
        assert_eq!(cap.ancestor_names(span), ["save.record", "turn", "session"]);
    }
    let backend_spans = cap.spans_named("backend.append");
    assert_eq!(backend_spans.len(), 4);
    for (span, pos) in backend_spans.iter().zip(["1", "2", "3", "4"]) {
        assert_eq!(span.fields.get("pos").unwrap(), pos);
        assert_eq!(
            cap.ancestor_names(span),
            ["backend.append", "save.record", "turn", "session"]
        );
    }
    let enqueued = cap.events_named("save.enqueued");
    assert_eq!(enqueued.len(), 4);
    assert!(
        enqueued
            .iter()
            .all(|e| e.fields.get("session_id").unwrap() == "session-ack")
    );
    assert!(
        enqueued
            .iter()
            .all(|e| e.fields.get("turn_id").unwrap() == "1")
    );
    let ack = cap.events_named("save.ack");
    assert_eq!(ack.len(), 4);
    let confirmed = cap.events_named("save.confirmed");
    assert_eq!(confirmed.len(), 4);
    assert_eq!(confirmed[3].fields.get("pos").unwrap(), "4");
    assert_eq!(confirmed[3].fields.get("through").unwrap(), "4");

    let completed = cap.events_named("turn.completed");
    assert_eq!(completed.len(), 1);
    assert_eq!(
        completed[0].fields.get("session_id").unwrap(),
        "session-ack"
    );
    assert_eq!(completed[0].fields.get("turn_id").unwrap(), "1");
    assert_eq!(completed[0].fields.get("through").unwrap(), "4");
    assert_eq!(completed[0].fields.get("outcome").unwrap(), "completed");
    assert_eq!(completed[0].parent, Some(turn_span.id));
    let completed_index = cap.event_index("turn.completed");
    let last_confirmed_index = cap.event_index_where("save.confirmed", "pos", "4");
    assert!(
        completed_index > last_confirmed_index,
        "turn.completed must follow final store confirmation"
    );
    assert!(
        cap.events_named("loop.finished")
            .iter()
            .any(|e| { e.fields.get("outcome").is_some_and(|v| v == "ok") })
    );
    assert!(
        cap.events_with_field("tool.finished", "call_id", "call-1")
            .len()
            == 1
    );
    assert_eq!(
        cap.events_with_field("model.attempt.finished", "calls", "1")
            .len(),
        1
    );
    cap.assert_no_text("INSTRUCTION_SECRET");
    cap.assert_no_text("prompt");
}

#[tokio::test(flavor = "current_thread")]
async fn nested_tools_and_rejected_call_keep_parent_and_span_ancestry() {
    let (capture, _guard) = CaptureSubscriber::install();
    struct NestedInner {
        router: Arc<std::sync::OnceLock<CheckedTools>>,
    }
    impl Tools for NestedInner {
        fn definitions(&self) -> Vec<Definition> {
            vec![
                Definition::new("outer", r#"{"type":"object"}"#),
                Definition::new("inner", r#"{"type":"object"}"#),
            ]
        }

        fn run(&self, call: Call) -> Pending<'_, Outcome> {
            Box::pin(async move { Outcome::new(call.id, Status::Succeeded, "outer") })
        }

        fn run_ctx(&self, call: Call, ctx: ToolContext) -> Pending<'_, Outcome> {
            let router = self.router.get().expect("router installed").clone();
            Box::pin(async move {
                if call.name == "outer" {
                    let child = router
                        .invoke_child(ctx, "inner".to_string(), "{}".to_string())
                        .await;
                    Outcome::new(call.id, child.status, child.content)
                } else {
                    Outcome::new(call.id, Status::Succeeded, "inner")
                }
            })
        }
    }

    let slot = Arc::new(std::sync::OnceLock::new());
    let router = Arc::new(CheckedTools::new(
        Arc::new(NestedInner {
            router: Arc::clone(&slot),
        }),
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
    ));
    slot.set((*router).clone())
        .unwrap_or_else(|_| panic!("router already set"));

    let backend = TestBackend::immediate();
    let session = open_session("session-nested", backend);
    let model = ScriptModel::new(vec![
        Script::Reply(reply(
            "calling",
            vec![call("c-outer", "outer"), call("c-missing", "missing")],
        )),
        Script::Reply(reply("done", Vec::new())),
    ]);
    let tools: Arc<dyn Tools> = router;
    let prepare: Arc<dyn Prepare> = FakePrepare::new("conn-nested", "model-nested");
    let (_, through, turn) = session.submit("prompt".to_string().into()).await.unwrap();
    let result = run_with(turn, through, model, tools, LoopHooks::new(prepare)).await;
    assert_eq!(result, Ok(()));
    session.shutdown().await.unwrap();

    let cap = capture.lock().unwrap();
    let tool_spans = cap.spans_named("tool");
    assert_eq!(
        tool_spans.len(),
        3,
        "outer, nested inner and rejected missing"
    );
    let outer = cap.spans_with_field("tool", "call_id", "c-outer")[0];
    let inner = cap.spans_with_field("tool", "call_id", "c-outer:1")[0];
    let missing = cap.spans_with_field("tool", "call_id", "c-missing")[0];
    assert_eq!(outer.fields.get("parent_call_id").unwrap(), "");
    assert_eq!(inner.fields.get("parent_call_id").unwrap(), "c-outer");
    assert_eq!(inner.fields.get("source").unwrap(), "native");
    assert_eq!(inner.fields.get("outcome").unwrap(), "succeeded");
    assert_eq!(inner.parent, Some(outer.id));
    assert_eq!(
        cap.ancestor_names(inner),
        ["tool", "tool", "step", "loop", "turn", "session"]
    );
    assert_eq!(missing.fields.get("source").unwrap(), "unknown");
    assert_eq!(missing.fields.get("outcome").unwrap(), "rejected");
    assert_eq!(missing.fields.get("dispatched").unwrap(), "false");
    assert_ne!(missing.parent, Some(outer.id));
    assert_eq!(cap.span_ancestors(missing.id)[1].name, "step");
    assert_eq!(outer.fields.get("outcome").unwrap(), "succeeded");
    assert!(
        cap.events_with_field("tool.finished", "call_id", "c-outer")
            .len()
            == 1
    );
    assert!(
        cap.events_with_field("tool.finished", "call_id", "c-outer:1")
            .len()
            == 1
    );
    assert!(
        cap.events_with_field("tool.finished", "call_id", "c-missing")
            .len()
            == 1
    );
}

#[tokio::test(flavor = "current_thread")]
async fn retry_wait_attempts_and_terminal_failure_categories() {
    let (capture, _guard) = CaptureSubscriber::install();
    let backend = TestBackend::immediate();
    let session = open_session("session-retry", backend);
    let model = ScriptModel::new(vec![
        Script::Fail(
            ModelError::new(Stop::Transient)
                .with_http_status(503)
                .with_message("RAW_PROVIDER_MESSAGE"),
        ),
        Script::Reply(reply("ok", Vec::new())),
    ]);
    let tools: Arc<dyn Tools> = checked_tools(FakeTools::new(&[]));
    let prepare: Arc<dyn Prepare> = FakePrepare::new("conn-retry", "model-retry");
    let mut hooks = LoopHooks::new(prepare);
    hooks.retry = RetryPolicy {
        max_attempts: 3,
        max_silent: 2,
        base: Duration::from_millis(1),
        max_backoff: Duration::from_millis(1),
        max_server_delay: Duration::from_secs(60),
        jitter: 0.0,
    };
    let (_, through, turn) = session.submit("prompt".to_string().into()).await.unwrap();
    let result = run_with(turn, through, model, tools, hooks).await;
    assert_eq!(result, Ok(()));
    session.shutdown().await.unwrap();

    let cap = capture.lock().unwrap();
    let attempts = cap.spans_named("model.attempt");
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0].fields.get("attempt").unwrap(), "1");
    assert_eq!(attempts[0].fields.get("outcome").unwrap(), "error");
    assert_eq!(attempts[0].fields.get("stop").unwrap(), "transient");
    assert_eq!(attempts[0].fields.get("http_status").unwrap(), "503");
    assert_eq!(attempts[1].fields.get("attempt").unwrap(), "2");
    assert_eq!(attempts[1].fields.get("outcome").unwrap(), "ok");
    let waits = cap.spans_named("retry.wait");
    assert_eq!(waits.len(), 1);
    assert_eq!(waits[0].fields.get("attempt").unwrap(), "2");
    assert_eq!(waits[0].fields.get("max_attempts").unwrap(), "3");
    assert_eq!(waits[0].fields.get("stop").unwrap(), "transient");
    assert_eq!(waits[0].fields.get("http_status").unwrap(), "503");
    assert_eq!(waits[0].fields.get("outcome").unwrap(), "waited");
    assert_eq!(
        cap.ancestor_names(waits[0]),
        ["retry.wait", "step", "loop", "turn", "session"]
    );
    assert_eq!(cap.events_named("model.failed").len(), 0);
    assert_eq!(cap.events_named("turn.failed").len(), 0);
    cap.assert_no_text("RAW_PROVIDER_MESSAGE");
}

#[tokio::test(flavor = "current_thread")]
async fn permanent_model_failure_warns_with_turn_identity_and_no_raw_message() {
    let (capture, _guard) = CaptureSubscriber::install();
    let backend = TestBackend::immediate();
    let session = open_session("session-limit", backend);
    let model = ScriptModel::new(vec![Script::Fail(
        ModelError::new(Stop::Limit)
            .with_http_status(429)
            .with_message("RAW_LIMIT_MESSAGE"),
    )]);
    let tools: Arc<dyn Tools> = checked_tools(FakeTools::new(&[]));
    let prepare: Arc<dyn Prepare> = FakePrepare::new("conn-limit", "model-limit");
    let (_, through, turn) = session.submit("prompt".to_string().into()).await.unwrap();
    let result = run_with(turn, through, model, tools, LoopHooks::new(prepare)).await;
    assert!(matches!(result, Err(Fault::Model(error)) if error.stop == Stop::Limit));
    let _ = session.shutdown().await;

    let cap = capture.lock().unwrap();
    let failed = cap.events_named("turn.failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].fields.get("session_id").unwrap(), "session-limit");
    assert_eq!(failed[0].fields.get("turn_id").unwrap(), "1");
    assert_eq!(failed[0].fields.get("outcome").unwrap(), "failed");
    assert_eq!(failed[0].fields.get("category").unwrap(), "model");
    assert_eq!(failed[0].fields.get("stop").unwrap(), "limit");
    assert_eq!(failed[0].fields.get("http_status").unwrap(), "429");
    let ancestors = cap.event_ancestors(failed[0]);
    assert_eq!(
        ancestors
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        ["turn", "session"]
    );
    assert_eq!(
        ancestors[0].fields.get("session_id").unwrap(),
        "session-limit"
    );
    assert_eq!(ancestors[0].fields.get("turn_id").unwrap(), "1");

    let loop_failed = cap.events_named("loop.failed");
    assert_eq!(loop_failed.len(), 1);
    assert_eq!(loop_failed[0].fields.get("stop").unwrap(), "limit");
    assert_eq!(loop_failed[0].fields.get("http_status").unwrap(), "429");
    let model_failed = cap.events_named("model.failed");
    assert_eq!(model_failed.len(), 1);
    assert_eq!(
        model_failed[0].fields.get("connection").unwrap(),
        "conn-limit"
    );
    assert_eq!(model_failed[0].fields.get("model").unwrap(), "model-limit");
    assert_eq!(model_failed[0].fields.get("stop").unwrap(), "limit");
    assert_eq!(model_failed[0].fields.get("http_status").unwrap(), "429");
    assert_eq!(cap.events_named("loop.finished").len(), 1);
    assert!(cap.events_named("turn.completed").is_empty());
    cap.assert_no_text("RAW_LIMIT_MESSAGE");
}

#[tokio::test(flavor = "current_thread")]
async fn cancellation_records_unresolved_dispatched_and_skipped_cancelled() {
    struct CancelTools {
        entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    }
    impl Tools for CancelTools {
        fn definitions(&self) -> Vec<Definition> {
            ["first", "slow", "skipped"]
                .into_iter()
                .map(|name| Definition::new(name, r#"{"type":"object"}"#))
                .collect()
        }
        fn run(&self, call: Call) -> Pending<'_, Outcome> {
            let entered = if call.name == "slow" {
                self.entered.lock().unwrap().take()
            } else {
                None
            };
            Box::pin(async move {
                match call.name.as_str() {
                    "first" => Outcome::new(call.id, Status::Succeeded, "first-ok"),
                    "slow" => {
                        if let Some(tx) = entered {
                            let _ = tx.send(());
                        }
                        std::future::pending::<()>().await;
                        unreachable!()
                    }
                    _ => Outcome::new(call.id, Status::Succeeded, "should-not-run"),
                }
            })
        }
    }

    let (capture, _guard) = CaptureSubscriber::install();
    let backend = TestBackend::immediate();
    let session = open_session("session-cancel", backend);
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let tools: Arc<dyn Tools> = checked_tools(Arc::new(CancelTools {
        entered: Mutex::new(Some(entered_tx)),
    }));
    let model = ScriptModel::new(vec![Script::Reply(reply(
        "calling",
        vec![
            call("call-first", "first"),
            call("call-slow", "slow"),
            call("call-skipped", "skipped"),
        ],
    ))]);
    let prepare: Arc<dyn Prepare> = FakePrepare::new("conn-cancel", "model-cancel");
    let (turn_id, through, turn) = session.submit("prompt".to_string().into()).await.unwrap();
    let run = tokio::spawn(run_with(
        turn,
        through,
        model,
        tools,
        LoopHooks::new(prepare),
    ));
    tokio::time::timeout(Duration::from_secs(5), entered_rx)
        .await
        .expect("slow tool never entered")
        .unwrap();
    session.cancel(turn_id).await.unwrap();
    let result = tokio::time::timeout(Duration::from_secs(5), run)
        .await
        .expect("cancelled loop did not finish")
        .expect("loop task panicked");
    assert_eq!(result, Err(Fault::Cancelled));
    let _ = session.shutdown().await;

    let cap = capture.lock().unwrap();
    let first = cap.spans_with_field("tool", "call_id", "call-first")[0];
    assert_eq!(first.fields.get("outcome").unwrap(), "succeeded");
    let slow = cap.spans_with_field("tool", "call_id", "call-slow")[0];
    assert_eq!(slow.fields.get("outcome").unwrap(), "unresolved");
    assert_eq!(slow.fields.get("dispatched").unwrap(), "true");
    assert!(
        cap.spans_with_field("tool", "call_id", "call-skipped")
            .is_empty()
    );
    assert_eq!(
        cap.events_with_field("tool.outcome", "call_id", "call-slow")
            .len(),
        1
    );
    assert_eq!(
        cap.events_with_field("tool.outcome", "call_id", "call-slow")[0]
            .fields
            .get("outcome")
            .unwrap(),
        "unresolved"
    );
    let skipped = cap.events_with_field("tool.outcome", "call_id", "call-skipped");
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0].fields.get("outcome").unwrap(), "cancelled");
    assert_eq!(
        skipped[0].fields.get("reason").unwrap(),
        "cancelled_before_dispatch"
    );
    let step = cap
        .spans_named("step")
        .into_iter()
        .find(|s| s.fields.get("step").is_some_and(|v| v == "1"))
        .unwrap();
    assert_eq!(step.fields.get("outcome").unwrap(), "cancelled");
    let loop_span = cap.spans_named("loop")[0];
    assert_eq!(loop_span.fields.get("outcome").unwrap(), "cancelled");
    let interrupted = cap.events_named("turn.interrupted");
    assert_eq!(interrupted.len(), 1);
    assert_eq!(
        interrupted[0].fields.get("session_id").unwrap(),
        "session-cancel"
    );
    assert_eq!(interrupted[0].fields.get("turn_id").unwrap(), "1");
    assert_eq!(interrupted[0].fields.get("outcome").unwrap(), "interrupted");
    assert_eq!(
        cap.ancestor_names(cap.spans_with_field("turn", "turn_id", "1")[0]),
        ["turn", "session"]
    );
    assert!(cap.events_named("turn.completed").is_empty());
    assert!(cap.event_index("turn.interrupted") > cap.event_index("save.confirmed"));
    let cap_events = cap.events_named("turn.interrupted");
    let ancestors = cap.event_ancestors(cap_events[0]);
    assert_eq!(ancestors[0].name, "turn");
    assert_eq!(
        ancestors[0].fields.get("session_id").unwrap(),
        "session-cancel"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn tool_drop_before_dispatch_vs_dispatched_without_cancellation() {
    struct PendingTool;
    impl Tools for PendingTool {
        fn definitions(&self) -> Vec<Definition> {
            vec![Definition::new("pending", r#"{"type":"object"}"#)]
        }
        fn run(&self, _call: Call) -> Pending<'_, Outcome> {
            Box::pin(std::future::pending())
        }
    }
    let (capture, _guard) = CaptureSubscriber::install();
    let router = checked_tools(Arc::new(PendingTool));

    // Dropped before any poll / before dispatch, with no cancellation.
    let idle = router.run_ctx(
        call("drop-idle", "pending"),
        ToolContext {
            call_id: "drop-idle".into(),
            generation: 0,
            cancel: CancelToken::new(),
            parent: None,
            scope: Default::default(),
            report: None,
        },
    );
    drop(idle);

    // Dropped before dispatch with a cancelled token.
    let cancel = CancelToken::new();
    cancel.cancel();
    let cancelled = router.run_ctx(
        call("drop-cancel", "pending"),
        ToolContext {
            call_id: "drop-cancel".into(),
            generation: 0,
            cancel,
            parent: None,
            scope: Default::default(),
            report: None,
        },
    );
    drop(cancelled);

    // Poll once so dispatch starts, then drop with no cancellation at all.
    let mut dispatched = router.run_ctx(
        call("drop-dispatched", "pending"),
        ToolContext {
            call_id: "drop-dispatched".into(),
            generation: 0,
            cancel: CancelToken::new(),
            parent: None,
            scope: Default::default(),
            report: None,
        },
    );
    let waker = futures_util::task::noop_waker();
    let mut cx = std::task::Context::from_waker(&waker);
    assert!(dispatched.as_mut().poll(&mut cx).is_pending());
    drop(dispatched);

    let cap = capture.lock().unwrap();
    let idle_span = cap.spans_with_field("tool", "call_id", "drop-idle")[0];
    assert_eq!(idle_span.fields.get("outcome").unwrap(), "incomplete");
    assert_eq!(idle_span.fields.get("dispatched").unwrap(), "false");
    let cancelled_span = cap.spans_with_field("tool", "call_id", "drop-cancel")[0];
    assert_eq!(cancelled_span.fields.get("outcome").unwrap(), "cancelled");
    assert_eq!(cancelled_span.fields.get("dispatched").unwrap(), "false");
    let dispatched_span = cap.spans_with_field("tool", "call_id", "drop-dispatched")[0];
    assert_eq!(dispatched_span.fields.get("outcome").unwrap(), "unresolved");
    assert_eq!(dispatched_span.fields.get("dispatched").unwrap(), "true");
    assert!(
        cap.events_with_field("tool.finished", "call_id", "drop-idle")
            .len()
            == 1
    );
    assert!(
        cap.events_with_field("tool.finished", "call_id", "drop-cancel")
            .len()
            == 1
    );
    assert!(
        cap.events_with_field("tool.finished", "call_id", "drop-dispatched")
            .len()
            == 1
    );
}

#[tokio::test(flavor = "current_thread")]
async fn concurrent_sessions_keep_spans_and_saves_under_their_own_origin() {
    let (capture, _guard) = CaptureSubscriber::install();
    let session_a = open_session("session-a", TestBackend::immediate());
    let session_b = open_session("session-b", TestBackend::immediate());
    let model_a = ScriptModel::new(vec![
        Script::Reply(reply("", vec![call("a-call", "echo")])),
        Script::Reply(reply("a done", Vec::new())),
    ]);
    let model_b = ScriptModel::new(vec![
        Script::Reply(reply("", vec![call("b-call", "echo")])),
        Script::Reply(reply("b done", Vec::new())),
    ]);
    let tools: Arc<dyn Tools> = checked_tools(FakeTools::new(&["echo"]));
    let prepare_a: Arc<dyn Prepare> = FakePrepare::new("conn-a", "model-a");
    let prepare_b: Arc<dyn Prepare> = FakePrepare::new("conn-b", "model-b");
    let (_, through_a, turn_a) = session_a
        .submit("prompt a".to_string().into())
        .await
        .unwrap();
    let (_, through_b, turn_b) = session_b
        .submit("prompt b".to_string().into())
        .await
        .unwrap();
    let run_a = run_with(
        turn_a,
        through_a,
        model_a,
        Arc::clone(&tools),
        LoopHooks::new(prepare_a),
    );
    let run_b = run_with(
        turn_b,
        through_b,
        model_b,
        Arc::clone(&tools),
        LoopHooks::new(prepare_b),
    );
    let (result_a, result_b) = tokio::join!(run_a, run_b);
    assert_eq!(result_a, Ok(()));
    assert_eq!(result_b, Ok(()));
    session_a.shutdown().await.unwrap();
    session_b.shutdown().await.unwrap();

    let cap = capture.lock().unwrap();
    let turns = cap.spans_named("turn");
    assert_eq!(turns.len(), 2);
    let turn_a = turns
        .iter()
        .find(|s| s.fields.get("session_id").is_some_and(|v| v == "session-a"))
        .unwrap();
    let turn_b = turns
        .iter()
        .find(|s| s.fields.get("session_id").is_some_and(|v| v == "session-b"))
        .unwrap();
    assert_eq!(turn_a.fields.get("turn_id").unwrap(), "1");
    assert_eq!(turn_b.fields.get("turn_id").unwrap(), "1");
    assert_eq!(cap.ancestor_names(turn_a), ["turn", "session"]);
    assert_eq!(cap.ancestor_names(turn_b), ["turn", "session"]);
    assert_ne!(turn_a.parent, turn_b.parent);

    for session in ["session-a", "session-b"] {
        let saves = cap.spans_with_field("save.record", "session_id", session);
        assert_eq!(saves.len(), 4);
        for span in saves {
            assert_eq!(span.fields.get("turn_id").unwrap(), "1");
            let ancestors = cap.ancestor_names(span);
            assert_eq!(ancestors, ["save.record", "turn", "session"]);
            let turn = cap.span_ancestors(span.id)[1];
            assert_eq!(turn.fields.get("session_id").unwrap(), session);
        }
        let completed = cap.events_with_field("turn.completed", "session_id", session);
        assert_eq!(completed.len(), 1);
        let ancestors = cap.event_ancestors(completed[0]);
        assert_eq!(ancestors[0].fields.get("session_id").unwrap(), session);
    }
    let tool_a = cap.spans_with_field("tool", "call_id", "a-call")[0];
    let tool_b = cap.spans_with_field("tool", "call_id", "b-call")[0];
    assert_eq!(
        cap.span_ancestors(tool_a.id)[4]
            .fields
            .get("session_id")
            .unwrap(),
        "session-a"
    );
    assert_eq!(
        cap.span_ancestors(tool_b.id)[4]
            .fields
            .get("session_id")
            .unwrap(),
        "session-b"
    );
    assert_ne!(tool_a.parent, tool_b.parent);
    cap.assert_no_text("prompt a");
    cap.assert_no_text("prompt b");
}

/// Native tools whose `hold` waits to be released, and says when it starts.
struct HoldingTools {
    entered: mpsc::UnboundedSender<()>,
    release: Arc<tokio::sync::Notify>,
}

impl Tools for HoldingTools {
    fn definitions(&self) -> Vec<Definition> {
        ["hold", "echo"]
            .map(|name| Definition::new(name, r#"{"type":"object"}"#))
            .to_vec()
    }

    fn run(&self, call: Call) -> Pending<'_, Outcome> {
        Box::pin(async move {
            if call.name == "hold" {
                self.entered.send(()).unwrap();
                self.release.notified().await;
            }
            Outcome::new(call.id, Status::Succeeded, "ok")
        })
    }
}

/// A model that says when it is asked, and never answers.
struct SilentModel(mpsc::UnboundedSender<()>);

impl Model for SilentModel {
    fn attempt(
        &self,
        _req: Arc<Request>,
        _cancel: CancelToken,
        _emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        self.0.send(()).unwrap();
        Box::pin(std::future::pending())
    }
}

/// A run hears of the calls made for it, also when another run shares the
/// router, starts while its script is between calls, and is then dropped.
#[tokio::test]
async fn nested_calls_are_reported_to_the_turn_that_dispatched_them() {
    let backend = TestBackend::immediate();
    let session_a = open_session("session-a", Arc::clone(&backend));
    let session_b = open_session("session-b", TestBackend::immediate());
    let (entered_tx, mut entered) = mpsc::unbounded_channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let tools: Arc<dyn Tools> = checked_tools(Arc::new(HoldingTools {
        entered: entered_tx,
        release: Arc::clone(&release),
    }));
    let script = Call {
        id: "script".to_string(),
        name: "codemode".to_string(),
        args: serde_json::json!({ "code": "await tools.hold({}); await tools.echo({});" })
            .to_string(),
    };
    let model_a = ScriptModel::new(vec![
        Script::Reply(reply("", vec![script])),
        Script::Reply(reply("done", Vec::new())),
    ]);
    let (_, through_a, turn_a) = session_a.submit("a".to_string().into()).await.unwrap();
    let (_, through_b, turn_b) = session_b.submit("b".to_string().into()).await.unwrap();

    let run_a = tokio::spawn(run_with(
        turn_a,
        through_a,
        model_a,
        Arc::clone(&tools),
        LoopHooks::new(FakePrepare::new("conn-a", "model-a")),
    ));
    entered.recv().await.unwrap();
    let (asked_tx, mut asked) = mpsc::unbounded_channel();
    let run_b = tokio::spawn(run_with(
        turn_b,
        through_b,
        Arc::new(SilentModel(asked_tx)),
        Arc::clone(&tools),
        LoopHooks::new(FakePrepare::new("conn-b", "model-b")),
    ));
    asked.recv().await.unwrap();
    run_b.abort();
    assert!(run_b.await.unwrap_err().is_cancelled());
    release.notify_one();
    run_a.await.unwrap().unwrap();

    session_a.shutdown().await.unwrap();
    session_b.shutdown().await.unwrap();
    let children: Vec<String> = backend
        .state
        .lock()
        .unwrap()
        .records
        .iter()
        .find_map(|record| match &record.entry {
            mote::contracts::Entry::Tool(outcome) => Some(outcome),
            _ => None,
        })
        .expect("the script's outcome is saved")
        .children
        .iter()
        .map(|child| child.name.clone())
        .collect();
    assert_eq!(children, ["hold", "echo"]);
}

#[tokio::test(flavor = "current_thread")]
async fn save_failure_keeps_origin_context_and_never_logs_error_text() {
    let (capture, _guard) = CaptureSubscriber::install();
    let backend = TestBackend::failing_from(2);
    let session = open_session("session-savefail", backend);
    let model = ScriptModel::new(vec![Script::Reply(reply("done", Vec::new()))]);
    let tools: Arc<dyn Tools> = checked_tools(FakeTools::new(&[]));
    let prepare: Arc<dyn Prepare> = FakePrepare::new("conn-fail", "model-fail");
    let (_, through, turn) = session.submit("prompt".to_string().into()).await.unwrap();
    let result = run_with(turn, through, model, tools, LoopHooks::new(prepare)).await;
    assert!(matches!(result, Err(Fault::Save(_))));
    let _ = session.shutdown().await;

    let cap = capture.lock().unwrap();
    let save_failed = cap.events_named("save.failed");
    assert_eq!(save_failed.len(), 1);
    assert_eq!(
        save_failed[0].fields.get("session_id").unwrap(),
        "session-savefail"
    );
    assert_eq!(save_failed[0].fields.get("turn_id").unwrap(), "1");
    assert_eq!(save_failed[0].fields.get("pos").unwrap(), "2");
    assert_eq!(save_failed[0].fields.get("category").unwrap(), "save");
    let ancestors = cap.event_ancestors(save_failed[0]);
    assert_eq!(
        ancestors
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        ["save.record", "turn", "session"]
    );
    assert_eq!(
        ancestors[0].fields.get("session_id").unwrap(),
        "session-savefail"
    );
    let failed = cap.events_named("turn.failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(
        failed[0].fields.get("session_id").unwrap(),
        "session-savefail"
    );
    assert_eq!(failed[0].fields.get("turn_id").unwrap(), "1");
    assert_eq!(failed[0].fields.get("category").unwrap(), "save");
    assert_eq!(failed[0].fields.get("save_fault").unwrap(), "true");
    let loop_finished = cap.events_named("loop.finished");
    assert_eq!(loop_finished.len(), 1);
    assert_eq!(loop_finished[0].fields.get("outcome").unwrap(), "failed");
    assert_eq!(loop_finished[0].fields.get("category").unwrap(), "save");
    cap.assert_no_text("RAW_SECRET_SAVE_MESSAGE");
}

// ---------------------------------------------------------------------------
// Provider boundary: loop vs direct requests, route metadata and usage.
// ---------------------------------------------------------------------------

struct OneShotTransport;
impl Transport for OneShotTransport {
    fn send(
        &self,
        _req: TransportRequest,
    ) -> Pending<'_, Result<TransportResponse, TransportError>> {
        Box::pin(async move {
            let body: mote::providers::ByteStream =
                Box::pin(futures_util::stream::iter(vec![Ok(vec![b'x'])]));
            Ok(TransportResponse {
                status: 200,
                headers: Vec::new(),
                body,
            })
        })
    }
}

struct ScriptDecoder {
    outcomes: Mutex<VecDeque<SessionUpdate>>,
}
impl ProviderDecoder for ScriptDecoder {
    fn encode(
        &self,
        _resolved: &ResolvedModel,
        _req: &Request,
    ) -> Result<EncodedRequest, ModelError> {
        Ok(EncodedRequest {
            route: "/v1/private-endpoint".to_string(),
            headers: Vec::new(),
            auth: mote::providers::RequestAuth::Bearer,
            body: b"BODY_SECRET_PROMPT".to_vec(),
        })
    }
    fn session(&self, _resolved: &ResolvedModel) -> Box<dyn DecodeSession> {
        let outcome = self.outcomes.lock().unwrap().pop_front();
        Box::new(OneShotSession { outcome })
    }
}
struct OneShotSession {
    outcome: Option<SessionUpdate>,
}
impl DecodeSession for OneShotSession {
    fn push(&mut self, _chunk: &[u8], _emit: &dyn Fn(Preview)) -> SessionUpdate {
        self.outcome.take().unwrap_or(SessionUpdate::Pending)
    }
}

#[tokio::test(flavor = "current_thread")]
async fn provider_request_spans_cover_loop_and_direct_without_double_counting() {
    let (capture, _guard) = CaptureSubscriber::install();
    let resolved = ResolvedModel {
        alias: "alias-p".to_string(),
        effort_support: EffortSupport::default(),
        model_id: "model-p".to_string(),
        connection_id: "conn-p".to_string(),
        kind: ConnectionKind::ApiKey,
        provider: "fake-provider".to_string(),
        limits: Limits {
            window: 1000,
            reserve: 100,
            framing: 10,
        },
    };
    let catalog = Arc::new(StaticCatalog::new(vec![resolved]));
    let credentials: Arc<dyn CredentialSource> = Arc::new(
        StaticCredentialSource::new()
            .with_credential("conn-p", Credential::api_key("conn-p", "CREDENTIAL_SECRET")),
    );
    let decoder = Arc::new(ScriptDecoder {
        outcomes: Mutex::new(VecDeque::from([
            SessionUpdate::Completed(reply("loop reply", Vec::new())),
            SessionUpdate::Completed(reply("direct reply", Vec::new())),
            SessionUpdate::Stopped(
                ModelError::new(Stop::AuthDenied)
                    .with_http_status(401)
                    .with_message("RAW_AUTH_MESSAGE"),
            ),
        ])),
    });
    let client = Arc::new(ProviderClient::new(
        catalog,
        credentials,
        Arc::new(OneShotTransport),
        decoder,
    ));
    let request = Arc::new(Request {
        web_search: false,
        effort: Default::default(),
        model: "model-p".to_string(),
        connection: "conn-p".to_string(),
        input: vec![Message::Instruction("PROMPT_SECRET".to_string())],
        tools: Vec::new(),
    });
    let reply = client
        .attempt(request, CancelToken::new(), Arc::new(|_| {}))
        .await
        .unwrap();
    assert_eq!(reply.text, "loop reply");
    let direct = client
        .request(
            DirectRequest {
                model: Some("alias-p".to_string()),
                effort: None,
                input: vec![Message::Instruction("DIRECT_PROMPT_SECRET".to_string())],
                tools: Vec::new(),
                web_search: false,
            },
            CancelToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(direct.text, "direct reply");
    let failed = client
        .request(
            DirectRequest {
                model: Some("alias-p".to_string()),
                effort: None,
                input: vec![Message::Instruction("FAILED_PROMPT_SECRET".to_string())],
                tools: Vec::new(),
                web_search: false,
            },
            CancelToken::new(),
        )
        .await;
    assert!(failed.is_err());

    let cap = capture.lock().unwrap();
    let spans = cap.spans_named("provider.request");
    assert_eq!(spans.len(), 3, "one provider span per attempt");
    assert_eq!(spans[0].fields.get("mode").unwrap(), "loop");
    assert_eq!(spans[0].fields.get("provider").unwrap(), "fake-provider");
    assert_eq!(spans[0].fields.get("connection").unwrap(), "conn-p");
    assert_eq!(spans[0].fields.get("model").unwrap(), "model-p");
    assert_eq!(spans[0].fields.get("outcome").unwrap(), "ok");
    assert_eq!(spans[0].fields.get("calls").unwrap(), "0");
    assert_eq!(spans[0].fields.get("input_tokens").unwrap(), "120");
    assert_eq!(spans[0].fields.get("output_tokens").unwrap(), "30");
    assert_eq!(spans[1].fields.get("mode").unwrap(), "direct");
    assert_eq!(spans[1].fields.get("outcome").unwrap(), "ok");
    assert_eq!(spans[2].fields.get("mode").unwrap(), "direct");
    assert_eq!(spans[2].fields.get("outcome").unwrap(), "error");
    assert_eq!(spans[2].fields.get("stop").unwrap(), "auth_denied");
    assert_eq!(spans[2].fields.get("http_status").unwrap(), "401");
    let finished = cap.events_with_field("provider.request.finished", "mode", "direct");
    assert_eq!(finished.len(), 2);
    assert_eq!(finished[1].fields.get("outcome").unwrap(), "error");
    assert_eq!(finished[1].fields.get("stop").unwrap(), "auth_denied");
    assert_eq!(finished[1].fields.get("level"), None);
    assert_eq!(finished[1].level, "WARN");
    cap.assert_no_text("PROMPT_SECRET");
    cap.assert_no_text("DIRECT_PROMPT_SECRET");
    cap.assert_no_text("BODY_SECRET_PROMPT");
    cap.assert_no_text("CREDENTIAL_SECRET");
    cap.assert_no_text("RAW_AUTH_MESSAGE");
    cap.assert_no_text("/v1/private-endpoint");
}
