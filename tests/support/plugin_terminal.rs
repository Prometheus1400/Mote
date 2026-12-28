//! The terminal of a real session, driven by keys and read as text.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use mote::terminal::{
    CaptureSink, Clock, InputEvent, LoopConfig, SharedQueueInput, SystemClock, TraceEntry,
    WriteKind, run_terminal,
};

use super::plugin_session::Session;

/// The terminal of a session, without a real one.
pub struct Terminal {
    pub input: SharedQueueInput,
    trace: Arc<Mutex<Vec<TraceEntry>>>,
    pub running: tokio::task::JoinHandle<mote::contracts::ResultOf<()>>,
}

impl Terminal {
    pub fn open(session: &Session) -> Terminal {
        Self::open_at(session, Arc::new(SystemClock))
    }

    /// The same, with the time of `clock`.
    pub fn open_at(session: &Session, clock: Arc<dyn Clock>) -> Terminal {
        let sink = CaptureSink::new(clock.clone());
        let (input, trace) = (SharedQueueInput::new(), sink.trace_handle());
        let config = LoopConfig {
            width: 90,
            height: 40,
            tick_interval: Duration::from_millis(10),
        };
        let port = Arc::clone(&session.headless);
        let running = tokio::spawn(run_terminal(port, input.clone(), sink, clock, config));
        Terminal {
            input,
            trace,
            running,
        }
    }

    /// The transcript since it was last replaced, and the live rows below it.
    pub fn screen(&self) -> (String, String) {
        let trace = self.trace.lock().unwrap();
        let (mut transcript, mut live) = (Vec::new(), Vec::new());
        for entry in trace.iter() {
            match entry.kind {
                WriteKind::Replaced => transcript = entry.lines.clone(),
                WriteKind::Committed => transcript.extend(entry.lines.clone()),
                WriteKind::Live => live = entry.lines.clone(),
                WriteKind::Resize { .. } => {}
            }
        }
        (transcript.join("\n"), live.join("\n"))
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
    #[allow(dead_code)]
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

    #[allow(dead_code)]
    pub fn send(&self, text: &str) {
        self.write(text);
        self.input.push(InputEvent::Enter);
    }
}
