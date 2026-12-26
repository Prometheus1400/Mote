mod support;

use std::sync::{Arc, Mutex};

use mote::contracts::{
    CancelToken, Definition, Entry, Fault, Message, Model, Preview, Record, Reply, Request, Stop,
    Store,
};
use support::{ControlledStore, ExpectedAttempt, ScriptedModel, call, gate};

fn request(tag: &str) -> Request {
    Request {
        effort: Default::default(),
        model: "scripted".to_owned(),
        connection: "scripted".to_owned(),
        input: vec![
            Message::Instruction("Report file changes.".to_owned()),
            Message::Instruction(tag.to_owned()),
        ],
        tools: vec![Definition {
            availability: mote::contracts::Availability::Everywhere,
            name: "read".to_owned(),
            schema: r#"{"type":"object"}"#.to_owned(),
        }],
    }
}

fn reply(text: &str) -> Reply {
    Reply {
        effort: None,
        replay: None,
        usage: None,
        metadata: None,
        text: text.to_owned(),
        calls: Vec::new(),
    }
}

fn record(pos: u64, entry: Entry) -> Record {
    Record { pos, entry }
}

fn noop_emit() -> Arc<dyn Fn(Preview) + Send + Sync> {
    Arc::new(|_| {})
}

#[tokio::test]
async fn matching_attempt_emits_previews_and_captures_request() {
    let req = request("step one");
    let edit_call = call(
        "e1",
        "edit",
        serde_json::json!({"path": "README.md", "old": "recieve", "new": "receive"}),
    );
    let parsed: serde_json::Value = serde_json::from_str(&edit_call.args).unwrap();
    assert_eq!(
        parsed,
        serde_json::json!({"path": "README.md", "old": "recieve", "new": "receive"})
    );
    let expected_reply = Reply {
        effort: None,
        replay: None,
        usage: None,
        metadata: None,
        text: "checking".to_owned(),
        calls: vec![edit_call],
    };
    let previews = vec![
        Preview::Text("checking".to_owned()),
        Preview::Tool("e1".to_owned()),
    ];
    let model = ScriptedModel::new(vec![
        ExpectedAttempt::reply(req.clone(), expected_reply.clone()).previews(previews.clone()),
    ]);

    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let emit: Arc<dyn Fn(Preview) + Send + Sync> =
        Arc::new(move |preview| sink.lock().unwrap().push(preview));

    let result = model
        .attempt(Arc::new(req.clone()), CancelToken::new(), emit)
        .await;
    assert_eq!(result, Ok(expected_reply));
    assert_eq!(*seen.lock().unwrap(), previews);
    assert_eq!(model.requests(), vec![req]);
    assert_eq!(model.check(), Ok(()));
}

#[tokio::test]
async fn scripted_stop_is_returned_and_consumed() {
    let req = request("retry");
    let model = ScriptedModel::new(vec![
        ExpectedAttempt::stop(req.clone(), Stop::Transient),
        ExpectedAttempt::reply(req.clone(), reply("second")),
    ]);

    assert_eq!(
        model
            .attempt(Arc::new(req.clone()), CancelToken::new(), noop_emit())
            .await,
        Err(Stop::Transient.into())
    );
    assert_eq!(
        model
            .attempt(Arc::new(req.clone()), CancelToken::new(), noop_emit())
            .await,
        Ok(reply("second"))
    );
    assert_eq!(model.requests(), vec![req.clone(), req]);
    assert_eq!(model.check(), Ok(()));
}

#[tokio::test]
async fn deliberately_wrong_request_fails_without_fallback() {
    let expected = request("expected");
    let actual = request("wrong");
    let model = ScriptedModel::new(vec![
        ExpectedAttempt::reply(expected.clone(), reply("first")),
        ExpectedAttempt::reply(expected, reply("fallback")),
    ]);

    let result = model
        .attempt(Arc::new(actual.clone()), CancelToken::new(), noop_emit())
        .await;
    assert_eq!(result, Err(Stop::Failed.into()));
    assert_eq!(model.requests(), vec![actual]);
    let err = model.check().unwrap_err();
    assert!(err.contains("mismatch"), "{err}");
    assert!(err.contains("wrong"), "{err}");
}

#[tokio::test]
async fn extra_attempt_fails() {
    let req = request("only");
    let model = ScriptedModel::new(vec![ExpectedAttempt::reply(req.clone(), reply("once"))]);

    assert_eq!(
        model
            .attempt(Arc::new(req.clone()), CancelToken::new(), noop_emit())
            .await,
        Ok(reply("once"))
    );
    assert_eq!(
        model
            .attempt(Arc::new(req.clone()), CancelToken::new(), noop_emit())
            .await,
        Err(Stop::Failed.into())
    );
    assert_eq!(model.requests(), vec![req.clone(), req]);
    let err = model.check().unwrap_err();
    assert!(err.contains("extra"), "{err}");
}

#[tokio::test]
async fn unused_model_response_fails_check() {
    let first = request("first");
    let second = request("second");
    let model = ScriptedModel::new(vec![
        ExpectedAttempt::reply(first.clone(), reply("one")),
        ExpectedAttempt::reply(second, reply("two")),
    ]);

    assert_eq!(
        model
            .attempt(Arc::new(first), CancelToken::new(), noop_emit())
            .await,
        Ok(reply("one"))
    );
    let err = model.check().unwrap_err();
    assert!(err.contains("unused"), "{err}");
}

#[tokio::test]
async fn gate_wait_fails_when_opener_dropped_before_opening() {
    let (gate, opener) = gate();
    drop(opener);

    let join = tokio::spawn(async move { gate.wait().await }).await;
    let error = join.expect_err("wait returned after opener dropped");
    assert!(error.is_panic(), "wait failed without panicking: {error}");
}

#[tokio::test]
async fn dropped_model_attempt_still_fails_check() {
    let req = request("dropped");
    let (started, started_opener) = gate();
    let (held, held_opener) = gate();
    let model = ScriptedModel::new(vec![
        ExpectedAttempt::reply(req.clone(), reply("never returned"))
            .signal_started(started_opener)
            .hold_until(held),
    ]);

    let mut attempt = model.attempt(Arc::new(req.clone()), CancelToken::new(), noop_emit());
    tokio::select! {
        biased;
        outcome = &mut attempt => panic!("held attempt finished unexpectedly: {outcome:?}"),
        _ = std::future::ready(()) => {}
    }
    assert!(started.is_open());
    drop(attempt);

    let err = model.check().unwrap_err();
    assert!(err.contains("dropped"), "{err}");
    assert_eq!(model.requests(), vec![req]);
    held_opener.open();
}

#[tokio::test]
async fn retry_after_dropped_attempt_is_rejected() {
    let req = request("dropped then retried");
    let (started, started_opener) = gate();
    let (held, _held_opener) = gate();
    let model = ScriptedModel::new(vec![
        ExpectedAttempt::reply(req.clone(), reply("once"))
            .signal_started(started_opener)
            .hold_until(held),
    ]);

    let mut attempt = model.attempt(Arc::new(req.clone()), CancelToken::new(), noop_emit());
    tokio::select! {
        biased;
        outcome = &mut attempt => panic!("held attempt finished unexpectedly: {outcome:?}"),
        _ = started.wait() => {}
    }
    drop(attempt);

    assert_eq!(
        model
            .attempt(Arc::new(req.clone()), CancelToken::new(), noop_emit())
            .await,
        Err(Stop::Failed.into())
    );
    let err = model.check().unwrap_err();
    assert!(err.contains("extra"), "{err}");
    assert_eq!(model.requests(), vec![req.clone(), req]);
}

#[tokio::test]
async fn concurrent_attempt_rejected_while_expectation_pending() {
    let req = request("held");
    let (started, started_opener) = gate();
    let (held, held_opener) = gate();
    let model = ScriptedModel::new(vec![
        ExpectedAttempt::reply(req.clone(), reply("first"))
            .signal_started(started_opener)
            .hold_until(held),
    ]);

    let mut first = model.attempt(Arc::new(req.clone()), CancelToken::new(), noop_emit());
    tokio::select! {
        biased;
        outcome = &mut first => panic!("held attempt finished unexpectedly: {outcome:?}"),
        _ = started.wait() => {}
    }

    assert_eq!(
        model
            .attempt(Arc::new(req.clone()), CancelToken::new(), noop_emit())
            .await,
        Err(Stop::Failed.into())
    );
    let err = model.check().unwrap_err();
    assert!(err.contains("extra"), "{err}");

    held_opener.open();
    assert_eq!(first.await, Ok(reply("first")));
    let err = model.check().unwrap_err();
    assert!(err.contains("extra"), "{err}");
    assert_eq!(model.requests(), vec![req.clone(), req]);
}

#[tokio::test]
async fn model_hold_gate_pauses_until_opened() {
    let req = request("gated");
    let (started, started_opener) = gate();
    let (held, held_opener) = gate();
    let previews = vec![Preview::Text("streamed".to_owned())];
    let model = ScriptedModel::new(vec![
        ExpectedAttempt::reply(req.clone(), reply("after gate"))
            .previews(previews.clone())
            .signal_started(started_opener)
            .hold_until(held),
    ]);

    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let emit: Arc<dyn Fn(Preview) + Send + Sync> =
        Arc::new(move |preview| sink.lock().unwrap().push(preview));

    let (result, ()) = tokio::join!(
        model.attempt(Arc::new(req.clone()), CancelToken::new(), emit),
        async {
            started.wait().await;
            assert!(seen.lock().unwrap().is_empty());
            assert_eq!(model.requests(), vec![req]);
            held_opener.open();
        }
    );

    assert_eq!(result, Ok(reply("after gate")));
    assert_eq!(*seen.lock().unwrap(), previews);
    assert_eq!(model.check(), Ok(()));
}

#[tokio::test]
async fn store_acknowledges_after_inspecting_records() {
    let first = record(1, Entry::User("one".to_owned()));
    let second = record(2, Entry::User("two".to_owned()));
    let store = ControlledStore::new(vec![first.clone(), second.clone()]);

    let (result, ()) = tokio::join!(store.append(first.clone()), async {
        store.received(1).await;
        assert_eq!(store.records(), vec![first.clone()]);
        store.ack(first.pos);
    });
    assert_eq!(result, Ok(first.pos));
    assert_eq!(store.records(), vec![first.clone()]);

    let (result, ()) = tokio::join!(store.append(second.clone()), async {
        let arrived = store.received_pos(second.pos).await;
        assert_eq!(arrived, second);
        store.ack(second.pos);
    });
    assert_eq!(result, Ok(second.pos));
    assert_eq!(store.records(), vec![first, second]);
    assert_eq!(store.check(), Ok(()));
}

#[tokio::test]
async fn store_reports_unacknowledged_save() {
    let only = record(1, Entry::User("one".to_owned()));
    let store = ControlledStore::new(vec![only.clone()]);

    let (result, ()) = tokio::join!(store.append(only.clone()), async {
        store.received(1).await;
        assert_eq!(store.records(), vec![only.clone()]);
        assert!(store.check().unwrap_err().contains("pending"));
        store.ack(only.pos);
    });

    assert_eq!(result, Ok(only.pos));
    assert_eq!(store.check(), Ok(()));
}

#[tokio::test]
async fn store_returns_scripted_save_error() {
    let saved = record(1, Entry::User("one".to_owned()));
    let store = ControlledStore::new(vec![saved.clone()]);

    let (result, ()) = tokio::join!(store.append(saved.clone()), async {
        let arrived = store.received_pos(saved.pos).await;
        assert_eq!(arrived.entry, Entry::User("one".to_owned()));
        store.fail(saved.pos, "disk full");
    });

    assert_eq!(result, Err(Fault::Save("disk full".to_owned())));
    assert_eq!(store.records(), vec![saved]);
    assert_eq!(store.check(), Ok(()));
}

#[tokio::test]
async fn store_rejects_wrong_record() {
    let store = ControlledStore::new(vec![record(1, Entry::User("expected".to_owned()))]);
    let wrong = record(1, Entry::User("wrong".to_owned()));

    let result = store.append(wrong.clone()).await;
    match result {
        Err(Fault::Save(message)) => assert!(message.contains("mismatch"), "{message}"),
        other => panic!("expected save fault, got {other:?}"),
    }
    assert_eq!(store.records(), vec![wrong]);
    assert!(store.check().unwrap_err().contains("mismatch"));
}

#[tokio::test]
async fn store_rejects_extra_record() {
    let first = record(1, Entry::User("one".to_owned()));
    let extra = record(2, Entry::User("extra".to_owned()));
    let store = ControlledStore::new(vec![first.clone()]);

    let (result, ()) = tokio::join!(store.append(first.clone()), async {
        store.received(1).await;
        store.ack(first.pos);
    });
    assert_eq!(result, Ok(first.pos));

    let result = store.append(extra.clone()).await;
    match result {
        Err(Fault::Save(message)) => assert!(message.contains("extra"), "{message}"),
        other => panic!("expected save fault, got {other:?}"),
    }
    assert_eq!(store.records(), vec![first, extra]);
    assert!(store.check().unwrap_err().contains("extra"));
}

#[tokio::test]
async fn store_reports_unused_expected_records() {
    let store = ControlledStore::new(vec![record(1, Entry::User("never".to_owned()))]);
    let err = store.check().unwrap_err();
    assert!(err.contains("never saved"), "{err}");
}
