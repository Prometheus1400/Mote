//! Text that tries to drive the terminal, and the check that it cannot.
//!
//! Each hostile sequence is placed in one field of a row (tool output,
//! argument, path, tool name, child name, error text, user message or
//! assistant text). The row is rendered collapsed and expanded where the
//! renderer takes the flag, then written through the real `RatatuiSink` byte
//! stream. The input's control bytes must never reach the terminal, no residue
//! of them may show as visible text, and the ordinary text around them must
//! survive.

use std::collections::HashMap;
use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use serde_json::json;

use mote::contracts::{Call, CallActivity, CallState, Entry, Outcome, Record, Reply, Status};
use mote::extensions::host::Loaded;
use mote::terminal::frontend::native::render_tool_group;
use mote::terminal::frontend::tool_presentation::{
    ToolChild, ToolKind, ToolPresentation, ToolState,
};
use mote::terminal::frontend::ui_helpers::strip_ansi;
use mote::terminal::frontend::views::ToolGroupTracker;
use mote::terminal::{OutputSink, RatatuiSink, StyledLine, render_record_styled};

const BEFORE: &str = "before-marker";
const AFTER: &str = "after-marker";

struct Case {
    name: &'static str,
    /// Sequence placed between the markers.
    payload: &'static str,
    /// Bytes from the input that must never reach the terminal.
    raw: &'static [&'static str],
    /// Text that must not appear as visible residue.
    residue: &'static [&'static str],
    /// Text that must survive between the markers.
    survives: &'static str,
}

const CASES: [Case; 11] = [
    Case {
        name: "csi_colour",
        payload: "\u{1b}[31m",
        raw: &["\u{1b}[31m"],
        residue: &["[31m"],
        survives: "",
    },
    Case {
        name: "cursor_move",
        payload: "\u{1b}[2A",
        raw: &["\u{1b}[2A"],
        residue: &["[2A"],
        survives: "",
    },
    Case {
        name: "osc8_link",
        payload: "\u{1b}]8;;https://example.test\u{7}link-text\u{1b}]8;;\u{7}",
        raw: &["\u{1b}]8;;"],
        residue: &["]8;;", "example.test"],
        survives: "link-text",
    },
    Case {
        name: "osc52_bel",
        payload: "\u{1b}]52;c;aGVsbG8=\u{7}",
        raw: &["\u{1b}]52;"],
        residue: &["]52;", "aGVsbG8="],
        survives: "",
    },
    Case {
        name: "osc52_st",
        payload: "\u{1b}]52;c;aGVsbG8=\u{1b}\\",
        raw: &["\u{1b}]52;"],
        residue: &["]52;", "aGVsbG8="],
        survives: "",
    },
    Case {
        name: "dcs",
        payload: "\u{1b}Pq#0;2;0;0;0\u{1b}\\",
        raw: &["\u{1b}P"],
        residue: &["Pq#0"],
        survives: "",
    },
    Case {
        name: "apc",
        payload: "\u{1b}_Gf=100;AAAA\u{1b}\\",
        raw: &["\u{1b}_"],
        residue: &["Gf=100"],
        survives: "",
    },
    Case {
        name: "c1_csi",
        payload: "\u{9b}31m",
        raw: &["\u{9b}"],
        residue: &["31m"],
        survives: "",
    },
    Case {
        name: "lone_carriage_return",
        payload: "\r",
        raw: &[],
        residue: &[],
        survives: "",
    },
    Case {
        name: "unterminated_osc",
        payload: "\u{1b}]8;;no-terminator",
        raw: &["\u{1b}]"],
        residue: &["]8;;"],
        survives: "no-terminator",
    },
    Case {
        name: "bidi_override",
        payload: "\u{202e}",
        raw: &["\u{202e}"],
        residue: &[],
        survives: "",
    },
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    Output,
    Argument,
    Path,
    ToolName,
    ChildName,
    ErrorText,
    UserMessage,
    AssistantText,
}

#[derive(Clone, Default)]
struct SharedWriter(Arc<Mutex<Vec<u8>>>);

impl Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Writes styled rows through the real sink and returns the raw bytes.
fn terminal_bytes(rows: &[StyledLine]) -> String {
    let writer = SharedWriter::default();
    let bytes = Arc::clone(&writer.0);
    let mut sink = RatatuiSink::new_with_size(writer, 40, 100, 40).expect("ratatui sink");
    sink.commit_styled(rows).expect("commit styled rows");
    sink.finish().expect("finish sink");
    let output = bytes.lock().unwrap().clone();
    String::from_utf8_lossy(&output).into_owned()
}

fn assistant_record(calls: Vec<Call>, text: &str) -> Record {
    Record {
        pos: 1,
        entry: Entry::Assistant(Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: text.into(),
            calls,
            usage: None,
            metadata: None,
        }),
    }
}

/// The tool call and outcome carrying `payload` in `field`.
pub fn tool_fixture(field: Field, payload: &str) -> (Call, Outcome) {
    let (name, args, content, status) = match field {
        Field::Output => (
            "read",
            json!({"path": "src/lib.rs"}),
            payload.to_owned(),
            Status::Succeeded,
        ),
        Field::Argument => (
            "shell",
            json!({"command": payload}),
            "ok".into(),
            Status::Succeeded,
        ),
        Field::Path => (
            "read",
            json!({"path": payload}),
            "ok".into(),
            Status::Succeeded,
        ),
        Field::ToolName => (payload, json!({}), "ok".into(), Status::Succeeded),
        Field::ErrorText => (
            "shell",
            json!({"command": "false"}),
            payload.to_owned(),
            Status::Failed,
        ),
        Field::ChildName => (
            "agent",
            json!({"task": "delegate"}),
            "ok".into(),
            Status::Succeeded,
        ),
        Field::UserMessage | Field::AssistantText => unreachable!("message fields have no call"),
    };
    let call = Call {
        id: "t1".into(),
        name: name.into(),
        args: args.to_string(),
    };
    (call, Outcome::new("t1", status, content))
}

/// Collapsed rows from the tool-group tracker, the path the presets' Lua
/// `tool_group` hooks feed.
async fn collapsed_tool_rows(loaded: &Loaded, field: Field, payload: &str) -> Vec<StyledLine> {
    let (call, outcome) = tool_fixture(field, payload);
    let mut tracker = ToolGroupTracker::new(100);
    tracker.on_call(CallActivity {
        id: "t1".into(),
        name: call.name.clone(),
        parent: None,
        state: CallState::Accepted,
        preview: None,
        outcome: None,
    });
    if field == Field::ChildName {
        tracker.on_call(CallActivity {
            id: "c1".into(),
            name: payload.into(),
            parent: Some("t1".into()),
            state: CallState::Accepted,
            preview: None,
            outcome: None,
        });
    }
    assert!(tracker.feed_record(&assistant_record(vec![call], "")));
    assert!(tracker.feed_record(&Record {
        pos: 2,
        entry: Entry::Tool(outcome),
    }));
    tracker.drain_live_rows_styled(loaded).await
}

/// Expanded rows from the native renderer, which takes the flag directly.
fn expanded_tool_rows(field: Field, payload: &str) -> Vec<StyledLine> {
    let (call, outcome) = tool_fixture(field, payload);
    let mut tool = ToolPresentation::from_recorded(&call, Some(&outcome));
    if field == Field::ChildName {
        tool.children.push(ToolChild {
            call_id: "c1".into(),
            name: payload.into(),
            parent: "t1".into(),
            kind: ToolKind::from_name("read"),
            state: ToolState::Succeeded,
        });
    }
    render_tool_group(&[tool], &HashMap::new(), 100, true)
}

async fn rows_for(loaded: &Loaded, field: Field, expanded: bool, payload: &str) -> Vec<StyledLine> {
    match field {
        Field::UserMessage => render_record_styled(
            &Record {
                pos: 1,
                entry: Entry::User(payload.into()),
            },
            100,
        ),
        Field::AssistantText => render_record_styled(&assistant_record(Vec::new(), payload), 100),
        _ if expanded => expanded_tool_rows(field, payload),
        _ => collapsed_tool_rows(loaded, field, payload).await,
    }
}

fn check(label: &str, case: &Case, bytes: &str, require_visible: bool) {
    for raw in case.raw {
        assert!(
            !bytes.contains(raw),
            "{label}: input control bytes {raw:?} reached the terminal"
        );
    }
    // The sink's own styling is removed here; anything from the input that
    // slipped through as text is still visible.
    let shown = strip_ansi(bytes);
    for residue in case.residue {
        assert!(
            !shown.contains(residue),
            "{label}: residue {residue:?} is visible in {shown:?}"
        );
    }
    if require_visible {
        assert!(
            shown.contains(BEFORE),
            "{label}: text before the sequence is missing"
        );
        assert!(
            shown.contains(AFTER),
            "{label}: text after the sequence is missing"
        );
    }
    if require_visible && !case.survives.is_empty() {
        assert!(
            shown.contains(case.survives),
            "{label}: {:?} did not survive in {shown:?}",
            case.survives
        );
    }
    if require_visible && case.name == "bidi_override" {
        assert!(
            shown.contains('\u{FFFD}'),
            "{label}: bidi override was not shown as a replacement character"
        );
    }
}

const FIELDS: [Field; 8] = [
    Field::Output,
    Field::Argument,
    Field::Path,
    Field::ToolName,
    Field::ChildName,
    Field::ErrorText,
    Field::UserMessage,
    Field::AssistantText,
];

/// Check every case in every field, drawn with the hooks of `loaded`. The
/// collapsed row of the look leaves out `summarised`: what it is about is
/// checked for residue and control bytes, but may not be shown.
pub async fn check_every_field(look: &str, loaded: &Loaded, summarised: &[Field]) {
    for field in FIELDS {
        run_matrix(look, loaded, field, summarised).await;
    }
}

async fn run_matrix(look: &str, loaded: &Loaded, field: Field, summarised: &[Field]) {
    // Message bodies have no collapsed or expanded form, and a collapsed
    // tool row does not show its output body.
    let modes: &[bool] = match field {
        Field::UserMessage | Field::AssistantText => &[false],
        Field::Output => &[true],
        _ => &[false, true],
    };
    for &expanded in modes {
        for case in &CASES {
            let payload = format!("{BEFORE}{}{AFTER}", case.payload);
            let rows = rows_for(loaded, field, expanded, &payload).await;
            let bytes = terminal_bytes(&rows);
            let label = format!(
                "look={look} field={field:?} expanded={expanded} case={}",
                case.name
            );
            // A collapsed child is always summarised.
            let summarised = field == Field::ChildName || summarised.contains(&field);
            let require_visible = expanded || !summarised;
            check(&label, case, &bytes, require_visible);
        }
    }
}
