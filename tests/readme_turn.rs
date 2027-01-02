use crate::prepare as local;
#[expect(
    dead_code,
    unused_imports,
    reason = "each suite uses its own part of the shared helpers"
)]
mod support;

use std::{
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use mote::{
    clients::local as headless,
    contracts::{
        Call, Definition, Entry, Event, Fault, Limits, Message, Observe, Outcome, Pending, Pos,
        Preview, Record, Reply, Request, ResultOf, Services, Status, Stop, ToolPreview, Tools,
        TurnId,
    },
    tools::NativeTools,
};
use tokio::sync::mpsc;

use local::local_prepare;
use support::store::ControlledStore;
use support::{ExpectedAttempt, Gate, ScriptedModel, call, gate};

const PROMPT: &str = "Fix the typo in README and tell me what changed.";
const ORIGINAL: &str = "I recieve updates.\n";
const FIXED: &str = "I receive updates.\n";
const EXPLANATION: &str = "Changed \"recieve\" to \"receive\" in README.md.";
const INSTRUCTION: &str = "Report file changes.";
const EDIT_OUTCOME: &str = "Replaced 1 occurrence in README.md.";
const TURN: TurnId = 1;
const DEADLOCK: Duration = Duration::from_secs(5);

type TurnEvent = (TurnId, Event);
type EventLog = Arc<Mutex<Vec<TurnEvent>>>;
type EventRx = mpsc::UnboundedReceiver<TurnEvent>;

struct CountingTools {
    inner: NativeTools,
    read_gate: Gate,
    edit_gate: Gate,
    calls: AtomicUsize,
    reads: AtomicUsize,
    edits: AtomicUsize,
}

impl CountingTools {
    fn new(inner: NativeTools, read_gate: Gate, edit_gate: Gate) -> Self {
        Self {
            inner,
            read_gate,
            edit_gate,
            calls: AtomicUsize::new(0),
            reads: AtomicUsize::new(0),
            edits: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    fn edits(&self) -> usize {
        self.edits.load(Ordering::SeqCst)
    }
}

impl Tools for CountingTools {
    fn definitions(&self) -> Vec<Definition> {
        self.inner.definitions()
    }

    fn run(&self, call: Call) -> Pending<'_, Outcome> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let gate = match call.name.as_str() {
                "read" => {
                    self.reads.fetch_add(1, Ordering::SeqCst);
                    Some(self.read_gate.clone())
                }
                "edit" => {
                    self.edits.fetch_add(1, Ordering::SeqCst);
                    Some(self.edit_gate.clone())
                }
                _ => None,
            };
            let outcome = self.inner.run(call).await;
            if let Some(gate) = gate {
                gate.wait().await;
            }
            outcome
        })
    }
}

fn record(pos: Pos, entry: Entry) -> Record {
    Record { pos, entry }
}

fn expected_request(definitions: &[Definition], entries: &[Entry]) -> Request {
    let mut input = vec![Message::Instruction(INSTRUCTION.to_owned())];
    input.extend(entries.iter().cloned().map(Message::Conversation));
    Request {
        web_search: false,
        effort: Default::default(),
        model: "scripted".to_owned(),
        connection: "scripted".to_owned(),
        input,
        tools: definitions.to_vec(),
    }
}

fn observer() -> (Observe, EventLog, EventRx) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&events);
    let (tx, rx) = mpsc::unbounded_channel();
    let observe: Observe = Arc::new(move |turn, event| {
        // The wait a retry carries is jittered; only its place matters here.
        let event = match event {
            Event::Retrying(_) => Event::Retrying(None),
            event => event,
        };
        log.lock().unwrap().push((turn, event.clone()));
        let _ = tx.send((turn, event));
    });
    (observe, events, rx)
}

async fn expect_event(events: &mut EventRx, expected: Event) {
    let (turn, event) = events.recv().await.expect("event channel closed");
    assert_eq!(turn, TURN);
    assert_eq!(event, expected);
}

async fn confirm_record(store: &ControlledStore, events: &mut EventRx, pos: Pos) {
    expect_event(events, Event::Accepted(pos)).await;
    let _ = store.received_pos(pos).await;
    store.ack(pos);
    expect_event(events, Event::Confirmed(pos)).await;
}

async fn drive(
    run: impl Future<Output = ResultOf<()>>,
    controller: impl Future<Output = ()>,
) -> ResultOf<()> {
    let (outcome, ()) = tokio::time::timeout(DEADLOCK, async { tokio::join!(run, controller) })
        .await
        .expect("deadlock timeout");
    outcome
}

#[expect(
    clippy::too_many_lines,
    reason = "the normal and retry cases share one read-edit-answer timeline whose gates tie dispatch, retry and completion assertions to store acknowledgements"
)]
async fn successful_turn(drop_preview: bool) {
    let dir = tempfile::tempdir().unwrap();
    let readme = dir.path().join("README.md");
    std::fs::write(&readme, ORIGINAL).unwrap();

    let native = NativeTools::new(dir.path().to_path_buf());
    let definitions = native.definitions();
    assert_eq!(
        definitions
            .iter()
            .map(|definition| definition.name.as_str())
            .collect::<Vec<_>>(),
        ["read", "edit", "write", "shell"]
    );

    let read_call = call("r1", "read", &serde_json::json!({"path": "README.md"}));
    let edit_call = call(
        "e1",
        "edit",
        &serde_json::json!({"path": "README.md", "old": "recieve", "new": "receive"}),
    );
    let read_reply = Reply {
        thinking: String::new(),
        sources: Vec::new(),
        effort: None,
        replay: None,
        usage: None,
        metadata: None,
        text: String::new(),
        calls: vec![read_call],
    };
    let edit_reply = Reply {
        thinking: String::new(),
        sources: Vec::new(),
        effort: None,
        replay: None,
        usage: None,
        metadata: None,
        text: String::new(),
        calls: vec![edit_call],
    };
    let explanation_reply = Reply {
        thinking: String::new(),
        sources: Vec::new(),
        effort: None,
        replay: None,
        usage: None,
        metadata: None,
        text: EXPLANATION.to_owned(),
        calls: Vec::new(),
    };
    let read_outcome = Outcome {
        children: Vec::new(),
        images: Vec::new(),
        id: "r1".to_owned(),
        status: Status::Succeeded,
        content: ORIGINAL.to_owned(),
    };
    let edit_outcome = Outcome {
        children: Vec::new(),
        images: Vec::new(),
        id: "e1".to_owned(),
        status: Status::Succeeded,
        content: EDIT_OUTCOME.to_owned(),
    };

    let entries = [
        Entry::User(PROMPT.into()),
        Entry::Assistant(read_reply.clone()),
        Entry::Tool(read_outcome),
        Entry::Assistant(edit_reply.clone()),
        Entry::Tool(edit_outcome),
        Entry::Assistant(explanation_reply.clone()),
    ];
    let request1 = expected_request(&definitions, &entries[..1]);
    let request2 = expected_request(&definitions, &entries[..3]);
    let request3 = expected_request(&definitions, &entries[..5]);
    let records: Vec<Record> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| record(index as Pos + 1, entry.clone()))
        .collect();
    let mut expected_requests = vec![request1.clone(), request2.clone()];
    if drop_preview {
        expected_requests.push(request2.clone());
    }
    expected_requests.push(request3.clone());

    let store = Arc::new(ControlledStore::new(records.clone()));
    let (read_gate, read_opener) = gate();
    let (edit_gate, edit_opener) = gate();
    let tools = Arc::new(CountingTools::new(native, read_gate, edit_gate));
    let builder = local_prepare(
        "scripted",
        Limits {
            window: 1000,
            reserve: 200,
            framing: 20,
        },
    );

    let (step1_gate, step1_opener) = gate();
    let (step2_gate, step2_opener) = gate();
    let (retry_gate, retry_opener) = gate();
    let (retry_started, retry_started_opener) = gate();
    let (answer_gate, answer_opener) = gate();
    let (step3_started, step3_started_opener) = gate();
    let edit_preview = Preview::Tool(ToolPreview::new("edit", "e1"));
    let mut attempts =
        vec![ExpectedAttempt::reply(request1.clone(), read_reply).hold_until(step1_gate)];
    if drop_preview {
        attempts.push(
            ExpectedAttempt::stop(request2.clone(), Stop::Transient)
                .previews([edit_preview.clone()])
                .hold_until(step2_gate),
        );
        attempts.push(
            ExpectedAttempt::reply(request2.clone(), edit_reply)
                .signal_started(retry_started_opener)
                .hold_until(retry_gate),
        );
    } else {
        attempts.push(ExpectedAttempt::reply(request2.clone(), edit_reply).hold_until(step2_gate));
    }
    attempts.push(
        ExpectedAttempt::reply(request3.clone(), explanation_reply)
            .signal_started(step3_started_opener)
            .hold_until(answer_gate),
    );
    let model = Arc::new(ScriptedModel::new(attempts));

    let (observe, events, mut event_rx) = observer();
    let services = Services {
        model: model.clone(),
        store: store.clone(),
        tools: tools.clone(),
        prepare: builder.clone(),
    };

    let expected_step2 = request2.clone();
    let expected_step3 = request3.clone();
    let controller_store = Arc::clone(&store);
    let controller_model = Arc::clone(&model);
    let controller_tools = Arc::clone(&tools);
    let controller_events = Arc::clone(&events);
    let controller_readme = readme.clone();
    let controller = async move {
        confirm_record(&controller_store, &mut event_rx, 1).await;
        step1_opener.open();

        confirm_record(&controller_store, &mut event_rx, 2).await;
        read_opener.open();

        confirm_record(&controller_store, &mut event_rx, 3).await;
        step2_opener.open();

        if drop_preview {
            expect_event(&mut event_rx, Event::Preview(edit_preview)).await;
            expect_event(&mut event_rx, Event::Retrying(None)).await;

            retry_started.wait().await;
            {
                assert_eq!(
                    std::fs::read(&controller_readme).unwrap(),
                    ORIGINAL.as_bytes()
                );
                assert_eq!(
                    (
                        controller_tools.calls(),
                        controller_tools.reads(),
                        controller_tools.edits()
                    ),
                    (1, 1, 0)
                );
                let attempts = controller_model.requests();
                assert_eq!(attempts.len(), 3);
                assert_eq!(attempts[1], expected_step2);
                assert_eq!(attempts[2], expected_step2);
                assert_eq!(attempts[1].input, attempts[2].input);
                assert_eq!(attempts[1].tools, attempts[2].tools);
                let log = controller_events.lock().unwrap().clone();
                assert_eq!(log.last(), Some(&(TURN, Event::Retrying(None))));
                assert!(
                    !log.iter().any(|(_, event)| matches!(
                        event,
                        Event::Accepted(4) | Event::Completed(_)
                    ))
                );
            }
            retry_opener.open();
        }

        confirm_record(&controller_store, &mut event_rx, 4).await;
        edit_opener.open();

        expect_event(&mut event_rx, Event::Accepted(5)).await;
        let _ = controller_store.received_pos(5).await;

        step3_started.wait().await;
        {
            let attempts = controller_model.requests();
            let expected_attempts = if drop_preview { 4 } else { 3 };
            assert_eq!(attempts.len(), expected_attempts);
            assert_eq!(attempts[expected_attempts - 1], expected_step3);
            let log = controller_events.lock().unwrap().clone();
            assert_eq!(log.last(), Some(&(TURN, Event::Accepted(5))));
            assert!(
                !log.iter()
                    .any(|(_, event)| matches!(event, Event::Confirmed(5) | Event::Completed(_)))
            );
        }
        answer_opener.open();

        expect_event(&mut event_rx, Event::Accepted(6)).await;
        controller_store.ack(5);
        expect_event(&mut event_rx, Event::Confirmed(5)).await;
        let _ = controller_store.received_pos(6).await;
        assert!(
            !controller_events
                .lock()
                .unwrap()
                .iter()
                .any(|(_, event)| matches!(event, Event::Completed(_)))
        );
        controller_store.ack(6);
        expect_event(&mut event_rx, Event::Confirmed(6)).await;
        expect_event(&mut event_rx, Event::Completed(6)).await;
    };

    let result = drive(
        headless::run_once(PROMPT.to_owned(), services, observe),
        controller,
    )
    .await;
    assert_eq!(result, Ok(()));

    assert_eq!(model.requests(), expected_requests);
    assert_eq!(model.check(), Ok(()));
    assert_eq!(builder.preparations(), 3);
    assert_eq!((tools.calls(), tools.reads(), tools.edits()), (2, 1, 1));
    let saved = store.records();
    assert_eq!(saved, records);
    assert_eq!(store.check(), Ok(()));
    let mut expected_events = vec![
        (TURN, Event::Accepted(1)),
        (TURN, Event::Confirmed(1)),
        (TURN, Event::Accepted(2)),
        (TURN, Event::Confirmed(2)),
        (TURN, Event::Accepted(3)),
        (TURN, Event::Confirmed(3)),
    ];
    if drop_preview {
        expected_events.push((
            TURN,
            Event::Preview(Preview::Tool(ToolPreview::new("edit", "e1"))),
        ));
        expected_events.push((TURN, Event::Retrying(None)));
    }
    expected_events.extend([
        (TURN, Event::Accepted(4)),
        (TURN, Event::Confirmed(4)),
        (TURN, Event::Accepted(5)),
        (TURN, Event::Accepted(6)),
        (TURN, Event::Confirmed(5)),
        (TURN, Event::Confirmed(6)),
        (TURN, Event::Completed(6)),
    ]);
    assert_eq!(*events.lock().unwrap(), expected_events);
    match &saved[5].entry {
        Entry::Assistant(reply) => {
            assert_eq!(reply.text, EXPLANATION);
            assert!(reply.calls.is_empty());
        }
        other => panic!("expected assistant explanation, got {other:?}"),
    }
    assert_eq!(std::fs::read(&readme).unwrap(), FIXED.as_bytes());
}

#[tokio::test]
async fn confirmed_edit() {
    successful_turn(false).await;
}

#[tokio::test(start_paused = true)]
async fn retry_after_preview() {
    successful_turn(true).await;
}

#[tokio::test]
async fn save_failure_while_response_held() {
    let dir = tempfile::tempdir().unwrap();
    let readme = dir.path().join("README.md");
    std::fs::write(&readme, ORIGINAL).unwrap();

    let native = NativeTools::new(dir.path().to_path_buf());
    let definitions = native.definitions();
    let builder = local_prepare(
        "scripted",
        Limits {
            window: 1000,
            reserve: 200,
            framing: 20,
        },
    );

    let user_entry = Entry::User(PROMPT.into());
    let request1 = expected_request(&definitions, std::slice::from_ref(&user_entry));
    let store = Arc::new(ControlledStore::new(vec![record(1, user_entry)]));

    let (started, started_opener) = gate();
    let (held, _held_opener) = gate();
    let reply = Reply {
        thinking: String::new(),
        sources: Vec::new(),
        effort: None,
        replay: None,
        usage: None,
        metadata: None,
        text: String::new(),
        calls: vec![call(
            "r1",
            "read",
            &serde_json::json!({"path": "README.md"}),
        )],
    };
    let model = Arc::new(ScriptedModel::new(vec![
        ExpectedAttempt::reply(request1.clone(), reply)
            .signal_started(started_opener)
            .hold_until(held),
    ]));

    let (observe, events, _event_rx) = observer();
    let services = Services {
        model: model.clone(),
        store: store.clone(),
        tools: Arc::new(native),
        prepare: builder.clone(),
    };

    let driver = {
        let store = Arc::clone(&store);
        async move {
            let _ = store.received_pos(1).await;
            started.wait().await;
            store.fail(1, "disk full");
        }
    };
    let result = drive(
        headless::run_once(PROMPT.to_owned(), services, observe),
        driver,
    )
    .await;

    assert_eq!(result, Err(Fault::Save("disk full".to_owned())));
    assert_eq!(model.requests(), vec![request1]);
    let check = model.check().unwrap_err();
    assert!(check.contains("dropped"), "{check}");
    assert_eq!(builder.preparations(), 1);
    assert_eq!(store.records(), vec![record(1, Entry::User(PROMPT.into()))]);
    assert_eq!(store.check(), Ok(()));
    assert_eq!(
        *events.lock().unwrap(),
        vec![
            (TURN, Event::Accepted(1)),
            (TURN, Event::Failed(Fault::Save("disk full".to_owned()))),
        ]
    );
    assert_eq!(std::fs::read(&readme).unwrap(), ORIGINAL.as_bytes());
}
