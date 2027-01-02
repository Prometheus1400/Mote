#[expect(
    dead_code,
    unused_imports,
    reason = "each suite uses its own part of the shared helpers"
)]
mod support;

use std::sync::Arc;

use crate::plugin_session;
use crate::scripted::{Attempt, Gate, QueueModel, Scripted};
use mote::contracts::{
    CancelToken, Definition, Entry, Fault, Message, Model, Preview, Record, Reply, Request, Stop,
    Store,
};
use plugin_session::Session;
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
            description: String::new(),
            availability: mote::contracts::Availability::Everywhere,
            name: "read".to_owned(),
            schema: r#"{"type":"object"}"#.to_owned(),
        }],
    }
}

fn reply(text: &str) -> Reply {
    Reply {
        thinking: String::new(),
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
    let only = record(1, Entry::User("one".into()));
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
    let store = ControlledStore::new(vec![record(1, Entry::User("expected".into()))]);
    let wrong = record(1, Entry::User("wrong".into()));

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
    let first = record(1, Entry::User("one".into()));
    let extra = record(2, Entry::User("extra".into()));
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
    let store = ControlledStore::new(vec![record(1, Entry::User("never".into()))]);
    let err = store.check().unwrap_err();
    assert!(err.contains("never saved"), "{err}");
}

/// One attempt at the shared queue, answered or not.
async fn ask(model: &Scripted, req: Request) -> Result<Reply, mote::contracts::ModelError> {
    model
        .attempt(Arc::new(req), CancelToken::new(), noop_emit())
        .await
}

/// What ending the test says, which has to be a failure.
fn ending(owner: impl Sized) -> String {
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(owner)));
    let panic = ended.expect_err("the test would have passed");
    panic.downcast_ref::<String>().unwrap().clone()
}

#[tokio::test]
async fn queue_fails_the_test_for_an_extra_or_an_unused_reply() {
    let model = QueueModel::new();
    model.reply("once", Vec::new());
    assert_eq!(ask(&model, request("one")).await, Ok(reply("once")));
    assert_eq!(model.check(), Ok(()));
    assert_eq!(ask(&model, request("two")).await, Err(Stop::Failed.into()));
    assert_eq!(model.attempts(), 2);
    let problems = ending(model);
    assert!(problems.contains("unexpected attempt 1"), "{problems}");
    assert!(problems.contains("two"), "{problems}");

    let model = QueueModel::new();
    model.reply("never", Vec::new());
    model.search(Attempt::reply(reply("never")));
    let problems = ending(model);
    assert!(problems.contains("1 scripted attempt(s)"), "{problems}");
    assert!(problems.contains("1 scripted search(s)"), "{problems}");
}

#[tokio::test]
async fn queue_answers_a_search_only_with_a_search() {
    let search = Request {
        web_search: true,
        ..request("search")
    };
    let model = QueueModel::new();
    model.reply("not a search", Vec::new());
    assert_eq!(ask(&model, search).await, Err(Stop::Failed.into()));
    let problems = ending(model);
    assert!(problems.contains("unexpected attempt 0"), "{problems}");
    assert!(problems.contains("1 scripted attempt(s)"), "{problems}");
}

#[tokio::test]
async fn queue_fails_the_test_for_a_cancelled_attempt_it_did_not_expect() {
    let gate = Gate::new();
    let dropped = async |attempt: Attempt| {
        let model = QueueModel::new();
        model.attempt_with(attempt.hold(&gate));
        tokio::select! {
            biased;
            result = ask(&model, request("held")) => panic!("not held: {result:?}"),
            _ = tokio::task::yield_now() => {}
        }
        model
    };
    let problems = ending(dropped(Attempt::reply(reply("x"))).await);
    assert!(problems.contains("attempt 0 was dropped"), "{problems}");
    drop(dropped(Attempt::reply(reply("x")).cut_off()).await);

    // Declared as cut off, but the turn went on.
    gate.release();
    let model = QueueModel::new();
    model.attempt_with(Attempt::reply(reply("x")).cut_off());
    ask(&model, request("free")).await.unwrap();
    let problems = ending(model);
    assert!(problems.contains("was to be cut off"), "{problems}");
}

#[tokio::test]
async fn plugin_session_fails_the_test_for_a_turn_nobody_expected() {
    // The turn reports its failure to nobody, as one a plugin starts does.
    let session = Session::open("", |_, headless| headless).await;
    session.expect_answers(1);
    session.headless.turn("expected".into()).await.unwrap();
    let headless = Arc::clone(&session.headless);
    let background = tokio::spawn(async move {
        let _ = headless.turn("nobody expects this".into()).await;
    });
    background.await.unwrap();
    let problems = ending(session);
    assert!(problems.contains("unexpected attempt 1"), "{problems}");
    assert!(problems.contains("nobody expects this"), "{problems}");

    let session = Session::open("", |_, headless| headless).await;
    session.expect_answers(1);
    assert!(ending(session).contains("never used"));
}
