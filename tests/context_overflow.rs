//! With no context manager of a plugin, the one that ships with Mote answers a
//! request that was too long: it summarizes what is old and asks again.

use mote::contracts::{Limits, ModelError, Stop};

use crate::plugin_session::{Session, Store};
use crate::scripted::reply;

#[tokio::test]
async fn an_overflow_is_summarized_and_asked_again() {
    let small = Limits {
        window: 12_000,
        reserve: 100,
        framing: 10,
    };
    let session = Session::open_limited(small, Store::Jsonl, "", ["", "", ""], |_, h| h).await;
    let model = &session.model;
    let answer = "older detailed answer. ".repeat(300);
    model.push(reply(&answer, vec![]));
    model.push(reply(&answer, vec![]));
    model.fail(ModelError::from(Stop::ContextOverflow));
    model.push(reply("Summary of the older answers.", vec![]));
    model.push(reply("recovered", vec![]));
    for text in ["one", "two", "three"] {
        session.drive(text).await.unwrap();
    }

    let requests = model.requests();
    assert_eq!(requests.len(), 5, "overflow, summary, then the retry");
    let sent = |index: usize| format!("{:?}", requests[index].input);
    let retry = sent(4);
    assert!(retry.contains("Summary of the older answers.") && retry.contains("three"));
    assert!(retry.len() < sent(2).len());
}
