use super::*;
use crate::contracts::Preview;
use crate::contracts::{
    Call, CallActivity, CallState, ChildCallRecord, Entry, Fault, Outcome, Reply, Status,
};
use crate::terminal::frontend::clock::ManualClock;

fn user(pos: Pos, text: &str) -> Record {
    Record {
        pos,
        entry: Entry::User(text.into()),
    }
}

fn assistant(pos: Pos, text: &str) -> Record {
    Record {
        pos,
        entry: Entry::Assistant(Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,

            usage: None,
            metadata: None,
            text: text.to_string(),
            calls: Vec::new(),
        }),
    }
}

fn tool_record(pos: Pos) -> Record {
    let mut outcome = Outcome::new("c1", Status::Succeeded, "review complete");
    outcome.children = vec![
        ChildCallRecord::new("r1", "read", "c1", Status::Rejected),
        ChildCallRecord::new("r2", "edit", "c1", Status::Succeeded),
    ];
    Record {
        pos,
        entry: Entry::Tool(outcome),
    }
}

const TOOL_CHILD_LINES: [&str; 2] = ["   × read  denied", "   • edit"];

fn idle_snapshot(through: Pos) -> Snapshot {
    Snapshot {
        ended_undelivered: None,
        session: Some("s1".to_string()),
        turn: None,
        phase: Phase::Idle,
        step: 0,
        attempt: 0,
        through,
        confirmed_through: through,
        pending_input: Vec::new(),
        partial_reply: String::new(),
        partial_thinking: String::new(),
        provisional_tool: None,
        calls: Vec::new(),
        effort: Default::default(),
    }
}

fn commits(effects: &[Effect]) -> Vec<String> {
    effects
        .iter()
        .flat_map(|effect| match effect {
            Effect::Commit(lines) => lines.clone(),
            _ => Vec::new(),
        })
        .collect()
}

fn pages(effects: &[Effect]) -> Vec<PageToken> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Page(token) => Some(token.clone()),
            _ => None,
        })
        .collect()
}

fn queued(kind: PendingKind, text: &str) -> PendingInput {
    PendingInput {
        id: 1,
        kind,
        text: text.to_string(),
        chips: Vec::new(),
    }
}

/// A log long enough to collapse into one placeholder.
/// Paste `text` as a paste handler that collapses it would.
fn collapse_paste(core: &mut TerminalCore, text: &str) {
    let lines = text.lines().count();
    let answer = serde_json::json!({ "label": "Pasted text", "detail": format!("{lines} lines") });
    core.composer_mut().paste_answered(text, &answer);
}

fn pasted_log() -> String {
    (1..=500).map(|line| format!("log line {line}\n")).collect()
}

fn definition(name: &str, target: CommandTarget, required_args: usize) -> CommandDefinition {
    CommandDefinition {
        name: name.to_string(),
        description: format!("{name} description"),
        target,
        owner: "test".to_string(),
        required_args,
        completions: Vec::new(),
        builtin: true,
    }
}

fn type_text(core: &mut TerminalCore, text: &str) -> Vec<Effect> {
    for c in text.chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    core.on_input(InputEvent::Enter)
}

fn caret_rows(core: &TerminalCore) -> Vec<String> {
    styled::plain_with_caret(&core.live_frame_styled())
}

#[path = "tests/commands.rs"]
mod commands;
#[path = "tests/effort_and_replay.rs"]
mod effort_and_replay;
#[path = "tests/input.rs"]
mod input;
#[path = "tests/live_view.rs"]
mod live_view;
#[path = "tests/notices.rs"]
mod notices;
#[path = "tests/sessions.rs"]
mod sessions;
#[path = "tests/transcript.rs"]
mod transcript;
