//! Deterministic regression for final-response promotion over a streaming
//! preview in the real terminal loop and Ratatui sink. The fixture uses the
//! bundled Lua UI, scripted session events, and an in-memory terminal writer;
//! no provider or model is involved.

use std::{
    io::{self, Write},
    sync::{Arc, Mutex},
    time::Duration,
};

use mote::contracts::{
    Call, Entry, InvokeOutcome, LiveEvent, Outcome, Page, Phase, Pos, Preview, Record, Reply,
    ResultOf, Snapshot, Status,
};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded};
use mote::terminal::{
    Attached, LiveSource, LoopConfig, ManualClock, QueueInput, RatatuiSink, SessionPort,
    run_terminal,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

const UI_OWNERS: [&str; 5] = [
    "bundled.status",
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
    "bundled.preset.default",
];

const WIDTH: u16 = 40;
const HEIGHT: u16 = 20;
const PREVIEW_MARKER: &str = "STREAMPOSITIONSENTINEL";
const HISTORY_MARKER: &str = "HISTORYPOSITIONMARKER";

fn bundled_ui() -> Vec<(String, String)> {
    BundledSources::embedded_only().specs_for(&UI_OWNERS)
}

fn idle_snapshot() -> Snapshot {
    Snapshot {
        session: Some("stream-position".to_string()),
        turn: None,
        phase: Phase::Idle,
        step: 0,
        attempt: 0,
        through: 0,
        confirmed_through: 0,
        pending_input: Vec::new(),
        partial_reply: String::new(),
        provisional_tool: None,
        calls: Vec::new(),
        effort: Default::default(),
    }
}

#[derive(Clone, Default)]
struct SharedWriter(Arc<Mutex<Vec<u8>>>);

impl SharedWriter {
    fn bytes(&self) -> Vec<u8> {
        self.0.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.0.lock().unwrap().clear();
    }
}

impl Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct ChannelSource {
    events: UnboundedReceiver<LiveEvent>,
}

impl LiveSource for ChannelSource {
    fn recv(&mut self) -> mote::contracts::Pending<'_, Option<LiveEvent>> {
        Box::pin(self.events.recv())
    }
}

struct ScriptPort {
    host: Arc<Loaded>,
    events: Mutex<Option<UnboundedReceiver<LiveEvent>>>,
}

impl SessionPort for ScriptPort {
    fn attach(&self) -> mote::contracts::Pending<'_, ResultOf<Attached>> {
        let snapshot = idle_snapshot();
        let events = self
            .events
            .lock()
            .unwrap()
            .take()
            .expect("attach requested once");
        Box::pin(async move {
            Ok(Attached {
                snapshot,
                source: Box::new(ChannelSource { events }),
            })
        })
    }

    fn page(
        &self,
        _session: Option<mote::contracts::SessionId>,
        _through: Pos,
        _cursor: Pos,
        _limit: usize,
    ) -> mote::contracts::Pending<'_, ResultOf<Page>> {
        Box::pin(async move {
            Ok(Page {
                records: Vec::new(),
                next: None,
            })
        })
    }

    fn invoke(
        &self,
        _name: &str,
        _arguments: Vec<String>,
    ) -> mote::contracts::Pending<'_, ResultOf<InvokeOutcome>> {
        Box::pin(async move { Ok(InvokeOutcome::Handled) })
    }

    fn command_definitions(
        &self,
    ) -> mote::contracts::Pending<'_, ResultOf<Vec<mote::commands::CommandDefinition>>> {
        Box::pin(async move { Ok(Vec::new()) })
    }

    fn complete_argument(
        &self,
        _name: &str,
        _prefix: &str,
        _preceding: Vec<String>,
    ) -> mote::contracts::Pending<'_, ResultOf<Vec<String>>> {
        Box::pin(async move { Ok(Vec::new()) })
    }

    fn ui_command(
        &self,
        _name: &str,
        _arguments: Vec<String>,
        _draft: String,
    ) -> mote::contracts::Pending<'_, ResultOf<Option<String>>> {
        Box::pin(async move { Ok(None) })
    }

    fn prompt(
        &self,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(mote::contracts::ControlReply::Started(1)) })
    }

    fn steer(
        &self,
        _turn: mote::contracts::TurnId,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(mote::contracts::ControlReply::Queued(1)) })
    }

    fn followup(
        &self,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(mote::contracts::ControlReply::QueuedForLater) })
    }

    fn interrupt(
        &self,
        _turn: mote::contracts::TurnId,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(mote::contracts::ControlReply::Stopping(1)) })
    }

    fn ui_host(&self) -> Option<Arc<Loaded>> {
        Some(self.host.clone())
    }

    fn resume_followups(&self) -> mote::contracts::Pending<'_, ResultOf<()>> {
        Box::pin(async move { Ok(()) })
    }

    fn remove_followup(&self, _index: usize) -> mote::contracts::Pending<'_, ResultOf<String>> {
        Box::pin(async move { Ok(String::new()) })
    }
}

fn preview_text() -> String {
    format!(
        "This streaming paragraph is deliberately long enough to wrap across several terminal rows before it settles. It keeps going with ordinary prose so the preview occupies multiple physical rows, and the position marker {PREVIEW_MARKER} remains near the end. After acceptance the same text becomes committed history."
    )
}

fn history_turn(prior_pairs: usize, start: Pos) -> Vec<Record> {
    let mut records = Vec::new();
    for index in 0..prior_pairs {
        let pos = start + (index as Pos) * 2;
        records.push(Record {
            pos,
            entry: Entry::User(format!("prior question {index}")),
        });
        records.push(Record {
            pos: pos + 1,
            entry: Entry::Assistant(Reply {
                effort: None,
                replay: None,
                text: format!("{HISTORY_MARKER} prior answer {index}"),
                calls: Vec::new(),
                usage: None,
                metadata: None,
            }),
        });
    }
    records
}

fn tool_group(start: Pos) -> Vec<Record> {
    let call = Call {
        id: "call-1".to_string(),
        name: "read".to_string(),
        args: "{}".to_string(),
    };
    vec![
        Record {
            pos: start,
            entry: Entry::User(format!("current question {HISTORY_MARKER}")),
        },
        Record {
            pos: start + 1,
            entry: Entry::Assistant(Reply {
                effort: None,
                replay: None,
                text: String::new(),
                calls: vec![call],
                usage: None,
                metadata: None,
            }),
        },
        Record {
            pos: start + 2,
            entry: Entry::Tool(Outcome::new("call-1", Status::Succeeded, "tool result")),
        },
    ]
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

fn occurrences(haystack: &[u8], needle: &str) -> usize {
    haystack
        .windows(needle.len())
        .filter(|window| *window == needle.as_bytes())
        .count()
}

async fn wait_for(writer: &SharedWriter, needle: &str) -> Vec<u8> {
    for _ in 0..100_000 {
        let bytes = writer.bytes();
        if contains(&bytes, needle) {
            return bytes;
        }
        tokio::task::yield_now().await;
    }
    panic!("timed out waiting for {needle:?} in terminal output");
}

async fn promote_after_preview(prior_pairs: usize) -> (Vec<u8>, Vec<u8>) {
    let loaded = Arc::new(
        host::load_with_home(None, bundled_ui(), None)
            .await
            .expect("bundled Lua UI loads offline"),
    );
    let (tx, rx): (UnboundedSender<LiveEvent>, UnboundedReceiver<LiveEvent>) = unbounded_channel();
    let port = Arc::new(ScriptPort {
        host: loaded,
        events: Mutex::new(Some(rx)),
    });
    let writer = SharedWriter::default();
    let bytes = writer.0.clone();
    let sink = RatatuiSink::new_with_size(writer.clone(), HEIGHT, WIDTH, HEIGHT)
        .expect("fixed-size ratatui sink");
    let clock = Arc::new(ManualClock::new());
    let task = tokio::spawn(run_terminal(
        port,
        QueueInput::new(Vec::new()),
        sink,
        clock,
        LoopConfig {
            width: WIDTH,
            height: HEIGHT,
            tick_interval: Duration::from_millis(5),
        },
    ));

    let prior = history_turn(prior_pairs, 1);
    let prior_through = prior.last().map(|record| record.pos).unwrap_or(0);
    let current_turn = if prior_pairs == 0 { 1 } else { 2 };
    if prior_pairs > 0 {
        for record in &prior {
            tx.send(LiveEvent::Accepted {
                turn: 1,
                record: record.clone(),
            })
            .unwrap();
        }
        tx.send(LiveEvent::Completed {
            turn: 1,
            through: prior_through,
        })
        .unwrap();
    }
    let current_base = prior_through + 1;
    let current = tool_group(current_base);
    for record in &current {
        tx.send(LiveEvent::Accepted {
            turn: current_turn,
            record: record.clone(),
        })
        .unwrap();
    }
    let preview = preview_text();
    tx.send(LiveEvent::Preview {
        turn: current_turn,
        step: 3,
        attempt: 1,
        preview: Preview::Text(preview.clone()),
    })
    .unwrap();

    let before_promotion = wait_for(&writer, PREVIEW_MARKER).await;
    writer.clear();

    let final_pos = current_base + current.len() as Pos;
    tx.send(LiveEvent::Accepted {
        turn: current_turn,
        record: Record {
            pos: final_pos,
            entry: Entry::Assistant(Reply {
                effort: None,
                replay: None,
                text: preview,
                calls: Vec::new(),
                usage: None,
                metadata: None,
            }),
        },
    })
    .unwrap();
    tx.send(LiveEvent::Completed {
        turn: current_turn,
        through: final_pos,
    })
    .unwrap();
    drop(tx);

    task.await
        .expect("terminal task")
        .expect("terminal loop completes");
    let after_promotion = bytes.lock().unwrap().clone();
    (before_promotion, after_promotion)
}

#[tokio::test]
async fn final_promotion_replaces_streaming_preview_without_repainting_stale_live_rows() {
    for prior_pairs in [0usize, 7] {
        let (before_promotion, after_promotion) = promote_after_preview(prior_pairs).await;
        assert!(
            contains(&before_promotion, PREVIEW_MARKER),
            "streamed preview must reach the real sink (prior pairs {prior_pairs})"
        );
        if prior_pairs == 0 {
            assert!(
                contains(&before_promotion, HISTORY_MARKER),
                "accepted history must be written before the preview"
            );
        }
        assert_eq!(
            occurrences(&after_promotion, PREVIEW_MARKER),
            1,
            "accepted response marker must be committed once without a stale live repaint (prior pairs {prior_pairs})"
        );
    }
}

#[tokio::test]
async fn short_history_stays_committed_when_final_response_fits() {
    let (before_promotion, after_promotion) = promote_after_preview(0).await;
    assert!(
        contains(&before_promotion, HISTORY_MARKER),
        "short accepted history reaches the screen before promotion"
    );
    assert_eq!(
        occurrences(&before_promotion, HISTORY_MARKER),
        1,
        "accepted history is not duplicated while streaming the preview"
    );
    assert!(
        !after_promotion
            .windows(4)
            .any(|window| window == b"\x1b[2J" || window == b"\x1b[3J"),
        "promotion must not clear or purge the screen"
    );
    assert_eq!(
        occurrences(&after_promotion, PREVIEW_MARKER),
        1,
        "promotion commits the accepted reply once"
    );
}
