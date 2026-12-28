//! Offline checks that tool, model and user text cannot drive the terminal.
//!
//! Each hostile sequence is placed in one field of a row (tool output,
//! argument, path, tool name, child name, error text, user message or
//! assistant text). The row is rendered for every preset, collapsed and
//! expanded where the renderer takes the flag, then written through the real
//! `RatatuiSink` byte stream. The assertions check that the input's control
//! bytes never reach the terminal, that no residue of them shows as visible
//! text, and that the ordinary text around them survives.

#[path = "support/presets.rs"]
mod presets;
use std::collections::HashMap;
use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use serde_json::json;

use mote::contracts::{Call, CallActivity, CallState, Entry, Outcome, Record, Reply, Status};
use mote::extensions::assets::BundledSources;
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
const THEMES: [&str; 3] = [
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
];
/// No plugin, then each bundled preset.
const PRESETS: [Option<&str>; 4] = [None, Some("quiet"), Some("codex"), Some("claude-code")];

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
enum Field {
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

async fn load(owner: Option<&str>) -> Arc<Loaded> {
    let specs = BundledSources::embedded_only().specs_for(&THEMES);
    Arc::new(
        presets::load(specs, owner)
            .await
            .expect("preset fixture load"),
    )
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
fn tool_fixture(field: Field, payload: &str) -> (Call, Outcome) {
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

async fn run_matrix(field: Field) {
    // Message bodies have no collapsed or expanded form, and a collapsed
    // tool row does not show its output body.
    let modes: &[bool] = match field {
        Field::UserMessage | Field::AssistantText => &[false],
        Field::Output => &[true],
        _ => &[false, true],
    };
    for owner in PRESETS {
        let loaded = load(owner).await;
        for &expanded in modes {
            for case in &CASES {
                let payload = format!("{BEFORE}{}{AFTER}", case.payload);
                let rows = rows_for(&loaded, field, expanded, &payload).await;
                let bytes = terminal_bytes(&rows);
                let label = format!(
                    "preset={owner:?} field={field:?} expanded={expanded} case={}",
                    case.name
                );
                // A collapsed child is summarised, so its name may not be shown;
                // the residue and control-byte checks still apply to it.
                // Neither is what a call of quiet's one row was about.
                let summarised = field == Field::ChildName
                    || owner == Some("quiet") && matches!(field, Field::Argument | Field::Path);
                let require_visible = expanded || !summarised;
                check(&label, case, &bytes, require_visible);
            }
        }
    }
}

#[tokio::test]
async fn tool_output_rows_cannot_control_the_terminal() {
    run_matrix(Field::Output).await;
}

#[tokio::test]
async fn tool_argument_rows_cannot_control_the_terminal() {
    run_matrix(Field::Argument).await;
}

#[tokio::test]
async fn tool_path_rows_cannot_control_the_terminal() {
    run_matrix(Field::Path).await;
}

#[tokio::test]
async fn tool_name_rows_cannot_control_the_terminal() {
    run_matrix(Field::ToolName).await;
}

#[tokio::test]
async fn child_name_rows_cannot_control_the_terminal() {
    run_matrix(Field::ChildName).await;
}

#[tokio::test]
async fn error_text_rows_cannot_control_the_terminal() {
    run_matrix(Field::ErrorText).await;
}

#[tokio::test]
async fn user_message_cannot_control_the_terminal() {
    run_matrix(Field::UserMessage).await;
}

#[tokio::test]
async fn assistant_text_cannot_control_the_terminal() {
    run_matrix(Field::AssistantText).await;
}

#[test]
fn sanitizer_keeps_joiners_and_right_to_left_letters() {
    use mote::terminal::frontend::styled::sanitize_text;
    let text = "a\u{200d}b\u{0301} \u{05d0}\u{0627}";
    assert_eq!(sanitize_text(text), text);
}

#[test]
fn raw_arguments_keep_escape_bytes_after_display_projection() {
    // Display sanitising must not touch what is recorded: the presentation
    // keeps the raw arguments, and the recorded call is not modified.
    let payload = "\u{1b}[31mred";
    let (call, outcome) = tool_fixture(Field::Argument, payload);
    let before = call.args.clone();
    let tool = ToolPresentation::from_recorded(&call, Some(&outcome));
    assert!(tool.raw_args.contains("31mred"));
    assert_eq!(call.args, before);
}
