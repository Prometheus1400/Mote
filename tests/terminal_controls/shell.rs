//! Shell mode: `!` and `!!` through the real session port and the real
//! terminal loop. The commands are harmless ones in a temporary directory.

use std::sync::{Arc, Mutex};

use mote::contracts::{CancelToken, Fault};
use mote::headless::PersistentHeadless;
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::{InputEvent, SessionPort as _, TraceEntry, WriteKind};
use mote::user_shell::{ShellCommand, ShellDone};

use super::picker::{
    finish_terminal, latest_live_contains, prompt_events, start_terminal, trace_contains,
    typed_events, wait_for,
};
use super::{Fixture, QueueModel, session_records, turn_ok, wait_idle, within};

async fn run(hl: &PersistentHeadless, draft: &str) -> ShellDone {
    let shell = ShellCommand::parse(draft).expect("a command");
    within(hl.run_shell(shell, CancelToken::new(), Arc::new(|_| {})))
        .await
        .unwrap_or_else(|fault| panic!("{draft:?} failed: {fault:?}"))
}

/// Everything saved in the store, as text.
fn stored(fx: &Fixture) -> String {
    std::fs::read_dir(&fx.store_root)
        .unwrap()
        .map(|file| std::fs::read(file.unwrap().path()).unwrap())
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .collect()
}

fn replaced_contains(trace: &Arc<Mutex<Vec<TraceEntry>>>, needle: &str) -> bool {
    trace.lock().unwrap().iter().any(|entry| {
        entry.kind == WriteKind::Replaced && entry.lines.iter().any(|line| line.contains(needle))
    })
}

#[tokio::test]
async fn the_model_sees_bang_runs_with_the_next_prompt_and_never_hidden_ones() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    let hl = fx.headless(model.clone(), None);
    within(hl.create("a")).await.unwrap();

    // The queue is empty, so a model attempt here would panic.
    let shown = run(&hl, "!printf %s-%s shown out").await;
    assert_eq!(shown.result.output, "shown-out\nexit status: 0");
    assert!(shown.saved.unwrap().is_some());
    let hidden = run(&hl, "!!printf %s-%s hid den").await;
    assert_eq!(hidden.result.output, "hid-den\nexit status: 0");
    assert_eq!(hidden.saved.unwrap(), None);
    assert!(!stored(&fx).contains("hid"), "a `!!` run is not saved");

    let records = session_records(&fx.store_root, "a.jsonl");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["entry"]["owner"], "mote.shell");

    model.reply("fixed", vec![]);
    turn_ok(&hl, "fix that").await;
    let report = "<user_shell_command>\\n$ printf %s-%s shown out\\nshown-out\\nexit status: 0\\n\
                  </user_shell_command>";
    let sent = format!("{:?}", model.requests());
    assert!(sent.contains(report), "{sent}");
    assert!(!sent.contains("hid"), "{sent}");

    // A run after a reply leaves the history forkable, and forking and
    // resuming keep the runs.
    run(&hl, "!true").await;
    within(hl.fork(4, None)).await.unwrap();
    model.reply("again", vec![]);
    turn_ok(&hl, "and now").await;
    within(hl.switch_session("a")).await.unwrap();
    model.reply("once more", vec![]);
    turn_ok(&hl, "still there").await;
    for request in &model.requests()[1..] {
        assert!(format!("{request:?}").contains(report), "{request:?}");
    }
    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn compaction_and_the_memory_manager_read_a_run_as_conversation() {
    for memory in [false, true] {
        let fx = Fixture::new();
        let model = QueueModel::new();
        let init = memory.then(|| {
            fx.write(
                "memory.lua",
                concat!(
                    "return { { dir = '",
                    env!("CARGO_MANIFEST_DIR"),
                    "', plugins = { 'mote.memory' } } }"
                ),
            )
        });
        let hl = fx.headless(model.clone(), init);
        within(hl.create("a")).await.unwrap();
        run(&hl, "!printf %s-%s kept here").await;
        run(&hl, "!!printf %s-%s hid den").await;
        model.reply("noted", vec![]);
        turn_ok(&hl, "read that").await;
        if !memory {
            model.reply("second", vec![]);
            turn_ok(&hl, "and more").await;
            // The summary request reads the run as part of the conversation.
            model.reply("SUMMARY", vec![]);
            assert!(within(hl.compact()).await.unwrap().is_some());
            let summarized = format!("{:?}", model.requests().last().unwrap());
            assert!(summarized.contains("kept-here"), "{summarized}");
            assert!(!summarized.contains("hid"), "{summarized}");
        }
        let sent = format!("{:?}", model.requests());
        assert_eq!(sent.contains("memory_search"), memory, "which manager ran");
        assert!(sent.contains("kept-here"), "memory {memory}: {sent}");
        assert!(!sent.contains("hid"), "memory {memory}: {sent}");
        within(hl.shutdown()).await;
    }
}

#[tokio::test]
async fn a_session_of_commands_is_listed_and_a_hidden_one_creates_none() {
    let fx = Fixture::new();
    let hl = fx.headless(QueueModel::new(), None);
    within(hl.create("a")).await.unwrap();
    run(&hl, "!!printf %s hidden").await;
    assert!(!within(hl.has_prompt()).await.unwrap());
    assert!(within(hl.session_rows(false)).await.unwrap().is_empty());

    run(&hl, "!printf %s seen").await;
    assert!(within(hl.has_prompt()).await.unwrap());
    let rows = within(hl.session_rows(false)).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label(), "!printf %s seen");
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn a_run_is_refused_during_a_turn_and_the_draft_is_kept() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    let (open, gate) = tokio::sync::watch::channel(false);
    model.reply_gated("done", gate);
    let hl = fx.headless(model.clone(), None);
    within(hl.create("a")).await.unwrap();
    let (input, trace, handle) = start_terminal(&hl);
    for event in prompt_events("hello") {
        input.push(event);
    }
    wait_for(|| hl.is_busy()).await;
    let direct = within(hl.run_shell(
        ShellCommand::parse("!touch made").unwrap(),
        CancelToken::new(),
        Arc::new(|_| {}),
    ))
    .await;
    assert!(matches!(direct, Err(Fault::Busy)), "{direct:?}");
    for event in prompt_events("!touch made") {
        input.push(event);
    }
    wait_for(|| trace_contains(&trace, "a turn is running ·")).await;
    assert!(latest_live_contains(&trace, "!touch made"));
    open.send(true).unwrap();
    wait_idle(&hl).await;
    assert!(!fx.work.join("made").exists());

    wait_for(|| latest_live_contains(&trace, "Enter runs this in the shell")).await;
    input.push(InputEvent::Enter);
    wait_for(|| fx.work.join("made").exists() && hl.confirmed_through() == 3).await;
    within(finish_terminal(input, handle)).await.unwrap();
    model.check_exhausted();
}

#[tokio::test]
async fn escape_stops_a_command_and_messages_wait_for_it() {
    let fx = Fixture::new();
    let hl = fx.headless(QueueModel::new(), None);
    within(hl.create("a")).await.unwrap();
    let (input, trace, handle) = start_terminal(&hl);
    for event in prompt_events("!printf '%s\\n' beg-un; sleep 30") {
        input.push(event);
    }
    wait_for(|| latest_live_contains(&trace, "Esc to stop")).await;
    wait_for(|| latest_live_contains(&trace, "   beg-un")).await;
    // What would reach the model or leave the session stays in the composer,
    // so what is typed next lands after it.
    for held in ["hello", "/retry", "/rewind"] {
        for event in prompt_events(held) {
            input.push(event);
        }
        input.push(InputEvent::Char('z'));
        let kept = format!("{held}z");
        wait_for(|| latest_live_contains(&trace, &kept)).await;
        for _ in kept.chars() {
            input.push(InputEvent::Backspace);
        }
        wait_for(|| !latest_live_contains(&trace, held)).await;
    }
    let refused = within(hl.retry_turn()).await;
    assert!(matches!(refused, Err(Fault::Invalid(_))), "{refused:?}");
    assert!(trace_contains(&trace, "a command is running ·"));
    input.push(InputEvent::Escape);
    wait_for(|| hl.confirmed_through() == 1).await;
    wait_for(|| trace_contains(&trace, "cancelled")).await;
    assert!(stored(&fx).contains("beg-un\\ncancelled by the user"));
    within(finish_terminal(input, handle)).await.unwrap();
}

#[tokio::test]
async fn a_pasted_command_needs_a_second_enter() {
    let fx = Fixture::new();
    let hl = fx.headless(QueueModel::new(), None);
    within(hl.create("a")).await.unwrap();
    let (input, trace, handle) = start_terminal(&hl);
    input.push(InputEvent::Paste("!touch pasted".to_string()));
    wait_for(|| latest_live_contains(&trace, "pasted text would run")).await;
    input.push(InputEvent::Enter);
    wait_for(|| latest_live_contains(&trace, "press Enter again")).await;
    assert!(!fx.work.join("pasted").exists());
    input.push(InputEvent::Enter);
    wait_for(|| fx.work.join("pasted").exists() && hl.confirmed_through() == 1).await;
    within(finish_terminal(input, handle)).await.unwrap();
}

#[tokio::test]
async fn a_hidden_run_survives_a_redraw_and_a_space_sends_the_text() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("ok", vec![]);
    let hl = fx.headless(model.clone(), None);
    within(hl.create("a")).await.unwrap();
    let (input, trace, handle) = start_terminal(&hl);
    for event in prompt_events("!!printf %s-%s se cret") {
        input.push(event);
    }
    // Its output can show before it ends, and until then another is refused.
    wait_for(|| trace_contains(&trace, "se-cret") && !latest_live_contains(&trace, "Esc to stop"))
        .await;
    for event in prompt_events("!printf %s-%s pub lic") {
        input.push(event);
    }
    wait_for(|| hl.confirmed_through() == 1).await;
    wait_for(|| trace_contains(&trace, "pub-lic")).await;
    input.push(InputEvent::Key(KeyStroke::named("ctrl+o", None)));
    wait_for(|| replaced_contains(&trace, "se-cret") && replaced_contains(&trace, "pub-lic")).await;

    for event in typed_events(" !important") {
        input.push(event);
    }
    input.push(InputEvent::Enter);
    wait_for(|| hl.confirmed_through() == 3 && !hl.is_busy()).await;
    let sent = format!("{:?}", model.requests());
    assert!(sent.contains(" !important"), "{sent}");
    assert!(!sent.contains("cret"), "{sent}");
    within(finish_terminal(input, handle)).await.unwrap();
    model.check_exhausted();
}
