//! What plugins hear of a turn: its start, each reply, the wait before another
//! request and its end, through a real session with a scripted model.

use std::time::Duration;

use mote::contracts::{Call, ModelError, Reply, Stop, Usage};
use mote::retry::RetryPolicy;
use mote::terminal::SessionPort;
use serde_json::{Value, json};

use crate::plugin_session::Session;
use crate::scripted::{Attempt, reply};

/// Writes down every event, in order.
const PROBE: &str = r#"
    local seen = mote.json.array()
    for _, name in ipairs({ "turn_started", "reply_accepted", "step_retrying", "turn_ended" }) do
        mote.on(name, function(payload) seen[#seen + 1] = { name = name, payload = payload } end)
    end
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

fn usage(input: u64, output: u64) -> Option<Usage> {
    Some(Usage {
        input_tokens: Some(input),
        output_tokens: Some(output),
        ..Usage::default()
    })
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
        usage: usage(10_000, 200),
        ..reply("", vec![read])
    }));
    session.model.attempt_with(Attempt::reply(Reply {
        usage: usage(12_000, 1_060),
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
