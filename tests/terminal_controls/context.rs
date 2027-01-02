//! The notice that the context is filling up, through the real session port
//! and the real terminal loop.

use std::sync::{Arc, Mutex};

use mote::clients::tui::{InputEvent, TraceEntry, WriteKind};

use super::picker::{
    RunningTerminal, finish_terminal, latest_live_contains, prompt_events, start_terminal,
    trace_contains, typed_events, wait_for,
};
use super::{Fixture, QueueModel, reply_using, within};

const NOTICE: &str = "% full (";

fn notices(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> Vec<String> {
    trace
        .lock()
        .unwrap()
        .iter()
        .filter(|entry| entry.kind != WriteKind::Live)
        .flat_map(|entry| entry.lines.iter())
        .filter(|line| line.contains(NOTICE))
        .cloned()
        .collect()
}

#[tokio::test]
async fn a_full_context_is_announced_once_and_again_after_a_resume() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.push(reply_using("first answer", 40_000));
    model.push(reply_using("second answer", 82_000));
    model.push(reply_using("third answer", 84_000));
    let hl = fx.headless(model.clone(), None);
    within(hl.create("a")).await.unwrap();
    let RunningTerminal {
        input,
        trace,
        handle,
    } = start_terminal(&hl);
    let send = |events: Vec<InputEvent>| events.into_iter().for_each(|event| input.push(event));

    send(prompt_events("one"));
    wait_for(|| trace_contains(&trace, "first answer")).await;
    wait_for(|| hl.confirmed_through() == 2).await;
    send(prompt_events("two"));
    wait_for(|| trace_contains(&trace, NOTICE)).await;
    send(prompt_events("three"));
    wait_for(|| trace_contains(&trace, "third answer")).await;
    wait_for(|| hl.confirmed_through() == 6).await;
    // A frame after the turn ended, so a second notice would be out.
    send(typed_events("later"));
    wait_for(|| latest_live_contains(&trace, "later")).await;
    let said = notices(&trace);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0]
            .contains("context 82% full (82.1k of 100k) · /compact shortens it, /new starts fresh"),
        "{said:?}"
    );
    finish_terminal(input, handle).await.unwrap();
    within(hl.shutdown()).await;

    // Resumed, it is said before anything is sent to a model.
    let resumed = fx.headless(model.clone(), None);
    within(resumed.resume("a")).await.unwrap();
    let RunningTerminal {
        input,
        trace,
        handle,
    } = start_terminal(&resumed);
    wait_for(|| trace_contains(&trace, "context 84% full (84.1k of 100k)")).await;
    finish_terminal(input, handle).await.unwrap();
    within(resumed.shutdown()).await;
    model.check_exhausted();
}

#[tokio::test]
async fn a_look_with_a_footer_posts_no_notice() {
    let fx = Fixture::new();
    let look = include_str!("../fixtures/look.lua");
    let init = fx.write("init.lua", "return { './look.lua' }");
    fx.write("look.lua", look);
    let model = QueueModel::new();
    model.push(reply_using("first answer", 92_000));
    let hl = fx.headless(model.clone(), Some(init));
    within(hl.create("a")).await.unwrap();
    let RunningTerminal {
        input,
        trace,
        handle,
    } = start_terminal(&hl);
    for event in prompt_events("one") {
        input.push(event);
    }
    wait_for(|| hl.confirmed_through() == 2).await;
    // A frame after the turn ended, so a notice would be out.
    typed_events("later")
        .into_iter()
        .for_each(|event| input.push(event));
    wait_for(|| latest_live_contains(&trace, "later")).await;
    wait_for(|| latest_live_contains(&trace, "look footer")).await;
    assert_eq!(notices(&trace), Vec::<String>::new());
    finish_terminal(input, handle).await.unwrap();
    within(hl.shutdown()).await;
}
