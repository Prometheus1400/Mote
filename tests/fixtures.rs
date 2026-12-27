#[allow(dead_code)]
mod support;

use std::sync::Arc;

use mote::contracts::{
    CancelToken, Definition, Entry, Fault, Message, Model, Preview, Record, Reply, Request, Stop,
    Store,
};
use support::store::ControlledStore;
use support::{ExpectedAttempt, ScriptedModel, gate};

fn request(tag: &str) -> Request {
    Request {
        web_search: false,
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
        sources: Vec::new(),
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
