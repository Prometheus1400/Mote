//! The terminal of a real session, driven by keys and read as text.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use mote::clients::tui::{
    CaptureSink, Clock, InputEvent, LoopConfig, SharedQueueInput, StatusReport, StyledLine,
    SystemClock, TypedTraceEntry, WriteKind, run_terminal,
};

use super::plugin_session::Session;
use crate::caret;
use crate::statuses;

/// The terminal of a session, without a real one.
pub struct Terminal {
    pub input: SharedQueueInput,
    trace: Arc<Mutex<Vec<TypedTraceEntry>>>,
    statuses: Arc<Mutex<Vec<StatusReport>>>,
    pub running: tokio::task::JoinHandle<mote::contracts::ResultOf<()>>,
}

impl Terminal {
    pub fn open(session: &Session) -> Terminal {
        Self::open_at(session, Arc::new(SystemClock))
    }

    /// The same, with the time of `clock`.
    pub fn open_at(session: &Session, clock: Arc<dyn Clock>) -> Terminal {
        Self::open_sized(session, clock, (90, 40))
    }

    /// The same, of this width and height.
    pub fn open_sized(session: &Session, clock: Arc<dyn Clock>, size: (u16, u16)) -> Terminal {
        Self::open_showing(session, clock, size, false)
    }

    /// The same, showing images when `images` holds.
    pub fn open_showing(
        session: &Session,
        clock: Arc<dyn Clock>,
        (width, height): (u16, u16),
        images: bool,
    ) -> Terminal {
        let mut sink = CaptureSink::new(clock.clone());
        if images {
            sink = sink.with_images();
        }
        let (input, trace) = (SharedQueueInput::new(), sink.typed_trace_handle());
        let statuses = sink.status_handle();
        let config = LoopConfig {
            width,
            height,
            tick_interval: Duration::from_millis(10),
        };
        let port = Arc::clone(&session.headless);
        let running = tokio::spawn(run_terminal(port, input.clone(), sink, clock, config));
        Terminal {
            input,
            trace,
            statuses,
            running,
        }
    }

    /// The transcript since it was last replaced, and the live rows below it,
    /// with `‸` where the cursor is and their left padding.
    pub fn screen(&self) -> (String, String) {
        let trace = self.trace.lock().unwrap();
        let (mut transcript, mut live) = (Vec::new(), Vec::new());
        for entry in trace.iter() {
            let text = || entry.lines.iter().map(StyledLine::plain_text);
            match entry.kind {
                WriteKind::Replaced => transcript = text().collect(),
                WriteKind::Committed => transcript.extend(text()),
                WriteKind::Live => {
                    let rows = caret::with_caret(&entry.lines);
                    // As wide on the left as on screen, so that columns compare.
                    live = (rows.into_iter().zip(&entry.lines))
                        .map(|(text, line)| " ".repeat(line.padding.left) + &text)
                        .collect();
                }
                WriteKind::Resize { .. } => {}
            }
        }
        (transcript.join("\n"), live.join("\n"))
    }

    /// Wait until the statuses reported to the terminal are `want`.
    pub async fn reported(&self, want: &[&str]) {
        statuses::reported(&self.statuses, want).await;
    }

    /// The statuses reported so far.
    pub fn statuses(&self) -> Vec<&'static str> {
        let reports = self.statuses.lock().unwrap();
        reports.iter().copied().map(statuses::name).collect()
    }

    /// Every write so far, in order.
    pub fn writes(&self) -> Vec<TypedTraceEntry> {
        self.trace.lock().unwrap().clone()
    }

    /// Leave the terminal, as with Ctrl+C until it ends.
    pub async fn close(&self) {
        for _ in 0..2000 {
            if self.running.is_finished() {
                return;
            }
            self.input.push(InputEvent::InterruptKey);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the terminal did not end");
    }

    /// The shape of the cursor in the live rows, or `None` when it is hidden.
    pub fn cursor(&self) -> Option<&'static str> {
        let trace = self.trace.lock().unwrap();
        let live = (trace.iter().rev()).find(|entry| entry.kind == WriteKind::Live);
        live.and_then(|entry| caret::shape(&entry.lines))
    }

    pub async fn until(&self, what: &str, ready: impl Fn(&str, &str) -> bool) -> (String, String) {
        for _ in 0..1000 {
            let (transcript, live) = self.screen();
            if ready(&transcript, &live) {
                return (transcript, live);
            }
            assert!(!self.running.is_finished(), "the terminal ended: {what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let (transcript, live) = self.screen();
        panic!("never {what}:\n{transcript}\n--- live ---\n{live}");
    }

    /// Wait until the terminal has handled every key so far and drawn a frame
    /// after them, which also runs the Lua callbacks that were due. It types a
    /// mark and deletes it again, so the draft is as before.
    pub async fn handled(&self) {
        self.input.push(InputEvent::Char('§'));
        self.until("typed the mark", |_, live| live.contains('§'))
            .await;
        self.input.push(InputEvent::Backspace);
        self.until("deleted the mark", |_, live| !live.contains('§'))
            .await;
    }

    pub fn write(&self, text: &str) {
        for key in text.chars() {
            self.input.push(InputEvent::Char(key));
        }
    }

    pub fn send(&self, text: &str) {
        self.write(text);
        self.input.push(InputEvent::Enter);
    }
}
