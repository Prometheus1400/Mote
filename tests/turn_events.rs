//! What plugins hear of a turn: its start, each reply, the wait before another
//! request and its end, through a real session with a scripted model.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use mote::agent::model_retry::RetryPolicy;
use mote::clients::port::SessionPort as _;
use mote::contracts::{Call, ModelError, Reply, Stop, TurnId, Usage};
use serde_json::{Value, json};

use crate::plugin_session::Session;
use crate::scripted::{Attempt, Gate, reply};

/// Writes down every event, in order. Its command sends the agent a message.
const PROBE: &str = r#"
    local seen = mote.json.array()
    for _, name in ipairs({ "turn_started", "reply_accepted", "step_retrying", "turn_ended" }) do
        mote.on(name, function(payload) seen[#seen + 1] = { name = name, payload = payload } end)
    end
    mote.commands.register("tell", function() mote.agent.send("from the plugin") end)
    mote.ui.register_view({ id = "probe", area = "above-composer", render = function()
        return { text = mote.json.encode(seen) }
    end })
"#;

async fn open() -> Session {
    Session::open_with(PROBE, "", |_, headless| headless).await
}

/// The payloads of every event called `name` that the plugin has heard.
async fn events(session: &Session, name: &str) -> Vec<Value> {
    let host = session.headless.ui_host().unwrap();
    let views = host.view_registrations();
    let probe = views.iter().find(|view| view.view_id == "probe").unwrap();
    let view = host
        .refresh_view(&probe.owner, "probe", vec![json!({})], None)
        .await
        .unwrap();
    let seen: Vec<Value> = serde_json::from_str(view.tree["text"].as_str().unwrap()).unwrap();
    seen.into_iter()
        .filter(|event| event["name"] == name)
        .map(|mut event| event["payload"].take())
        .collect()
}

fn usage(input: u64, output: u64) -> Usage {
    Usage {
        input_tokens: Some(input),
        output_tokens: Some(output),
        ..Usage::default()
    }
}

#[tokio::test]
async fn a_turn_says_what_was_asked_what_each_reply_called_and_used_and_how_it_ended() {
    let session = open().await;
    std::fs::write(session.work().join("a.txt"), "body\n").unwrap();
    let read = Call {
        id: "c1".into(),
        name: "read".into(),
        args: json!({ "path": "a.txt" }).to_string(),
    };
    session.model.attempt_with(Attempt::reply(Reply {
        usage: Some(usage(10_000, 200)),
        ..reply("", vec![read])
    }));
    session.model.attempt_with(Attempt::reply(Reply {
        usage: Some(usage(12_000, 1_060)),
        ..reply("done", vec![])
    }));
    session.drive("go").await.unwrap();

    assert_eq!(events(&session, "turn_started").await[0]["text"], "go");
    let replies = events(&session, "reply_accepted").await;
    assert_eq!(replies.len(), 2);
    assert_eq!(
        replies[0]["calls"],
        json!([{ "id": "c1", "name": "read", "argument": "a.txt" }])
    );
    assert_eq!(replies[1]["usage"]["input_tokens"], 12_000);
    assert_eq!(replies[1]["turn_usage"]["input_tokens"], 22_000);
    let ended = events(&session, "turn_ended").await;
    assert_eq!(ended.len(), 1);
    assert_eq!(
        (&ended[0]["steps"], &ended[0]["tools"]),
        (&json!(2), &json!(1))
    );
}

#[tokio::test]
async fn reply_events_use_the_registered_display_kind_for_call_arguments() {
    let plugin = r#"
        mote.tools.register("lookup", function() return "ok" end)
        mote.ui.register_tool_display("lookup", { kind = "shell" })
        local seen = mote.json.array()
        mote.on("reply_accepted", function(payload)
            seen[#seen + 1] = { name = "reply_accepted", payload = payload }
        end)
        mote.ui.register_view({ id = "probe", area = "above-composer", render = function()
            return { text = mote.json.encode(seen) }
        end })
    "#;
    let session = Session::open_with(plugin, "", |_, headless| headless).await;
    session.model.attempt_with(Attempt::reply(Reply {
        usage: Some(usage(10, 1)),
        ..reply(
            "",
            vec![Call {
                id: "c1".into(),
                name: "lookup".into(),
                args: json!({ "command": "echo hi" }).to_string(),
            }],
        )
    }));
    session
        .model
        .attempt_with(Attempt::reply(reply("done", vec![])));
    session.drive("go").await.unwrap();

    let replies = events(&session, "reply_accepted").await;
    assert_eq!(
        replies[0]["calls"],
        json!([
            { "id": "c1", "name": "lookup", "argument": "echo hi" }
        ])
    );
}

#[tokio::test]
async fn a_wait_before_another_request_says_why_and_for_how_long() {
    let session = open().await;
    session.headless.set_retry_policy(RetryPolicy {
        base: Duration::from_secs(20),
        jitter: 0.0,
        ..RetryPolicy::DEFAULT
    });
    let busy = ModelError::new(Stop::Transient)
        .with_http_status(429)
        .with_provider("openai");
    session.model.attempt_with(Attempt::fail(busy));
    let headless = session.headless.clone();
    let turn = tokio::spawn(async move { headless.turn("go".into()).await });
    for _ in 0..500 {
        if !events(&session, "step_retrying").await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        events(&session, "step_retrying").await,
        [
            json!({ "turn": 1, "step": 1, "attempt": 2, "reason": "openai rate limited",
            "max_attempts": 5, "delay_ms": 20_000 })
        ]
    );
    session.headless.interrupt(1).await.unwrap();
    let _ = turn.await.unwrap();
}

/// The payloads of `name` for one turn.
async fn of_turn(session: &Session, name: &str, turn: TurnId) -> Vec<Value> {
    let mut all = events(session, name).await;
    all.retain(|payload| payload["turn"] == json!(turn));
    all
}

/// Turn 1 fails before the model says anything, so that it can be retried.
async fn open_failed() -> Session {
    let session = open().await;
    session.model.attempt_with(Attempt::fail(Stop::AuthDenied));
    session.drive("go").await.unwrap_err();
    std::fs::write(session.work().join("a.txt"), "body\n").unwrap();
    session
}

/// A reply that reads `a.txt`.
fn reads() -> Attempt {
    let read = Call {
        id: "c1".into(),
        name: "read".into(),
        args: json!({ "path": "a.txt" }).to_string(),
    };
    Attempt::reply(Reply {
        usage: Some(usage(100, 10)),
        ..reply("", vec![read])
    })
}

fn answers(text: &str) -> Attempt {
    Attempt::reply(Reply {
        usage: Some(usage(200, 20)),
        ..reply(text, vec![])
    })
}

async fn retry(session: &Session) -> Result<(), mote::contracts::Fault> {
    session.idle().await;
    let ended = session.headless.retry().await;
    session.heard().await;
    ended
}

/// Wait until the model has reached the attempt that `gate` holds.
async fn reached(gate: &Gate) {
    for _ in 0..1000 {
        if gate.started.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("the model was not asked");
}

/// One start without a message, and one end that counts what the retry did.
async fn assert_retried(session: &Session, status: &str, replies: usize, input: u64, output: u64) {
    assert_eq!(
        of_turn(session, "turn_started", 2).await,
        [json!({ "turn": 2, "cause": "retry" })]
    );
    assert_eq!(of_turn(session, "reply_accepted", 2).await.len(), replies);
    let ended = of_turn(session, "turn_ended", 2).await;
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(
        (&ended[0]["status"], &ended[0]["steps"], &ended[0]["tools"]),
        (&json!(status), &json!(replies), &json!(1))
    );
    assert_eq!(
        (
            &ended[0]["usage"]["input_tokens"],
            &ended[0]["usage"]["output_tokens"]
        ),
        (&json!(input), &json!(output))
    );
}

#[tokio::test]
async fn a_retry_that_completes_starts_and_ends_like_any_turn() {
    let session = open_failed().await;
    session.model.attempt_with(reads());
    session.model.attempt_with(answers("done"));
    retry(&session).await.unwrap();
    assert_retried(&session, "completed", 2, 300, 30).await;
}

#[tokio::test]
async fn a_retry_that_fails_starts_and_ends_like_any_turn() {
    let session = open_failed().await;
    session.model.attempt_with(reads());
    session.model.attempt_with(Attempt::fail(Stop::AuthDenied));
    retry(&session).await.unwrap_err();
    assert_retried(&session, "failed", 1, 100, 10).await;
}

#[tokio::test]
async fn a_retry_that_is_interrupted_starts_and_ends_like_any_turn() {
    let session = open_failed().await;
    let gate = Gate::new();
    session.model.attempt_with(reads());
    session
        .model
        .attempt_with(answers("never").hold(&gate).cut_off());
    session.idle().await;
    let headless = Arc::clone(&session.headless);
    let turn = tokio::spawn(async move { headless.retry().await });
    reached(&gate).await;
    session.headless.interrupt(2).await.unwrap();
    let _ = turn.await.unwrap();
    session.heard().await;
    assert_retried(&session, "interrupted", 1, 100, 10).await;
}

#[tokio::test]
async fn steering_a_retry_does_not_start_it_again() {
    let session = open_failed().await;
    let gate = Gate::new();
    session.model.attempt_with(reads().hold(&gate));
    session.model.attempt_with(answers("done"));
    session.idle().await;
    let headless = Arc::clone(&session.headless);
    let turn = tokio::spawn(async move { headless.retry().await });
    reached(&gate).await;
    session.headless.steer(2, "shorter".into()).await.unwrap();
    gate.release();
    turn.await.unwrap().unwrap();
    session.heard().await;
    assert_retried(&session, "completed", 2, 300, 30).await;
}

#[tokio::test]
async fn a_prompt_a_queued_message_and_a_plugins_message_each_start_a_turn() {
    let session = open().await;
    let gate = Gate::new();
    session.model.attempt_with(answers("one").hold(&gate));
    session.model.attempt_with(answers("two"));
    let headless = Arc::clone(&session.headless);
    let turn = tokio::spawn(async move { headless.turn("first".into()).await });
    reached(&gate).await;
    session.headless.followup("second".into()).await.unwrap();
    gate.release();
    turn.await.unwrap().unwrap();
    session.settled_after(2).await;
    session.model.attempt_with(answers("three"));
    session
        .headless
        .invoke_command("tell", Vec::new())
        .await
        .unwrap();
    session.settled_after(3).await;

    let mut started = events(&session, "turn_started").await;
    let from = started[2].as_object_mut().unwrap().remove("from");
    assert!(
        from.as_ref().is_some_and(Value::is_string),
        "{from:?} in {started:?}"
    );
    assert_eq!(
        started,
        [
            json!({ "turn": 1, "cause": "prompt", "pos": 1, "text": "first" }),
            json!({ "turn": 2, "cause": "prompt", "pos": 3, "text": "second" }),
            json!({ "turn": 3, "cause": "message", "pos": 5, "text": "from the plugin" }),
        ]
    );
    assert_eq!(events(&session, "turn_ended").await.len(), 3);
}
