//! Deterministic regression for final-response promotion over a streaming
//! preview in the real terminal loop and Ratatui sink. The fixture uses the
//! bundled Lua UI, scripted session events, and an in-memory terminal writer;
//! no provider or model is involved.

use std::{sync::Arc, time::Duration};

use mote::clients::tui::{LoopConfig, ManualClock, QueueInput, RatatuiSink, run_terminal};
use mote::contracts::{Call, Entry, LiveEvent, Outcome, Pos, Preview, Record, Reply, Status};
use mote::extensions::assets::BundledSources;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::port;
use crate::writer;
use port::ScriptPort;
use writer::SharedWriter;

const UI_OWNERS: [&str; 3] = [
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
];

const WIDTH: u16 = 40;
const HEIGHT: u16 = 20;
const PREVIEW_MARKER: &str = "STREAMPOSITIONSENTINEL";
const HISTORY_MARKER: &str = "HISTORYPOSITIONMARKER";

fn bundled_ui() -> Vec<(String, String)> {
    BundledSources::embedded_only().specs_for(&UI_OWNERS)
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
            entry: Entry::User(format!("prior question {index}").into()),
        });
        records.push(Record {
            pos: pos + 1,
            entry: Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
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
            entry: Entry::User(format!("current question {HISTORY_MARKER}").into()),
        },
        Record {
            pos: start + 1,
            entry: Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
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
        mote::extensions::host::load_with_home(None, bundled_ui(), None)
            .await
            .expect("bundled Lua UI loads offline"),
    );
    let (tx, rx): (UnboundedSender<LiveEvent>, UnboundedReceiver<LiveEvent>) = unbounded_channel();
    let port = Arc::new(
        ScriptPort::new(Some(loaded))
            .session("stream-position")
            .channel(rx),
    );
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
        preview: Preview::Text(preview.clone()).into(),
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
                thinking: String::new(),
                sources: Vec::new(),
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
async fn final_promotion_commits_the_preview_once_without_clearing_or_repainting() {
    for prior_pairs in [0usize, 7] {
        let (before_promotion, after_promotion) = promote_after_preview(prior_pairs).await;
        assert!(
            contains(&before_promotion, PREVIEW_MARKER),
            "streamed preview must reach the real sink (prior pairs {prior_pairs})"
        );
        if prior_pairs == 0 {
            assert_eq!(
                occurrences(&before_promotion, HISTORY_MARKER),
                1,
                "short accepted history reaches the screen once, before promotion"
            );
        }
        assert_eq!(
            occurrences(&after_promotion, PREVIEW_MARKER),
            1,
            "accepted response marker must be committed once without a stale live repaint (prior pairs {prior_pairs})"
        );
        assert!(
            !after_promotion
                .windows(4)
                .any(|window| window == b"\x1b[2J" || window == b"\x1b[3J"),
            "promotion must not clear or purge the screen (prior pairs {prior_pairs})"
        );
    }
}
