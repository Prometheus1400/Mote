//! A `persist = true` notice that cannot be saved. Scripted port, offline.

use std::{sync::Arc, time::Duration};

use mote::clients::tui::{
    CaptureSink, Clock, InputEvent, LoopConfig, ManualClock, SharedQueueInput, WriteKind,
    run_terminal,
};
use mote::extensions::host::{self, Loaded};
use tokio::sync::mpsc::unbounded_channel;

use crate::port::ScriptPort;

const DEADLOCK: Duration = Duration::from_secs(20);

const NOTE: &str = r#"return { setup = function()
    mote.ui.register_action("note", function()
        mote.ui.notify("SAVEME", { persist = true })
    end)
end }"#;

const NOTIFIER: &str = r#"return { setup = function()
    mote.ui.register_notice(function(notice)
        return { lines = { "drawn: " .. notice.text } }
    end)
end }"#;

/// Post a notice on a port that cannot save it, and return the transcript.
async fn transcript(plugins: &[(&str, &str)]) -> String {
    let specs = plugins
        .iter()
        .map(|(owner, source)| (owner.to_string(), source.to_string()))
        .collect();
    let loaded: Arc<Loaded> = Arc::new(host::load(None, specs).await.expect("fixture loads"));
    let (events, source) = unbounded_channel();
    let port = Arc::new(ScriptPort::new(Some(Arc::clone(&loaded))).channel(source));
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let trace = sink.trace_handle();
    let input = SharedQueueInput::new();
    let terminal = tokio::spawn(run_terminal(
        port,
        input.clone(),
        sink,
        clock,
        LoopConfig {
            width: 80,
            height: 24,
            tick_interval: Duration::from_millis(1),
        },
    ));
    let committed = || {
        trace
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .flat_map(|entry| entry.lines.iter().cloned())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let action = loaded.action_registrations().remove(0);
    tokio::time::timeout(DEADLOCK, async {
        // The composer is drawn once the loop has attached.
        while trace.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        loaded
            .invoke_action(&action.owner, "note", Vec::new(), None)
            .await
            .unwrap();
        input.push(InputEvent::Char('x'));
        while !committed().contains("not saved") {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no diagnostic:\n{}", committed()));
    drop(events);
    tokio::time::timeout(DEADLOCK, async {
        while !terminal.is_finished() {
            input.push(InputEvent::InterruptKey);
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the loop stops");
    terminal.await.unwrap().unwrap();
    committed()
}

fn assert_diagnostic_follows(transcript: &str) {
    assert_eq!(transcript.matches("SAVEME").count(), 1, "{transcript}");
    let notice = transcript.find("SAVEME").expect("the notice");
    let diagnostic = transcript.find("not saved").expect("the diagnostic");
    assert!(notice < diagnostic, "{transcript}");
}

#[tokio::test]
async fn a_failed_save_is_reported_below_its_notice() {
    assert_diagnostic_follows(&transcript(&[("fixture.note", NOTE)]).await);
}

#[tokio::test]
async fn a_failed_save_is_reported_below_a_notice_the_look_draws() {
    let shown = transcript(&[("fixture.note", NOTE), ("fixture.notifier", NOTIFIER)]).await;
    assert!(shown.contains("drawn: SAVEME"), "{shown}");
    assert_diagnostic_follows(&shown);
}

/// The transcript gutter goes beside a notice, so the hook is told the width
/// that is left, and a row that fills it keeps its end.
#[tokio::test]
async fn a_row_as_wide_as_the_notice_hook_is_told_fits_beside_the_gutter() {
    const WIDE: &str = r#"return { setup = function()
        mote.ui.register_notice(function(notice, ctx)
            if notice.text ~= "SAVEME" then return nil end
            return { lines = { ("x"):rep(ctx.width - 1) .. "Z" } }
        end)
    end }"#;
    let shown = transcript(&[("me.note", NOTE), ("me.wide", WIDE)]).await;
    let row = shown.lines().find(|row| row.contains('x')).expect("drawn");
    assert!(row.ends_with("xZ"), "{row:?}");
    assert_eq!(row.chars().count(), 80, "{row:?}");
}
