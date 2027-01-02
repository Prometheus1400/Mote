use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::contracts::{
    Chip, Fault, LiveEvent, MAX_PAGE_ENTRIES, Pos, QueueChange, SessionId, TurnId,
};

/// What a program can ask for. A line also carries an `id`, which the answer
/// repeats.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// The current state. Live events follow from exactly that point on. Each
    /// event of a numbered stream carries its number. Attaching again with the
    /// same number, or without one, replaces that stream only.
    Attach {
        #[serde(default)]
        stream: Option<u64>,
    },
    /// End a numbered stream.
    Detach {
        stream: u64,
    },
    /// Saved records from `cursor` up to `through`.
    Page {
        through: Pos,
        #[serde(default = "first")]
        cursor: Pos,
        #[serde(default = "most")]
        limit: usize,
    },
    Prompt {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        chips: Vec<Chip>,
    },
    Steer {
        turn: TurnId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        chips: Vec<Chip>,
    },
    FollowUp {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        chips: Vec<Chip>,
    },
    Interrupt {
        turn: TurnId,
    },
    ResumeFollowUps {},
    /// The messages that wait.
    Queue {},
    /// Change them, by their ids.
    ChangeQueue {
        change: QueueChange,
    },
}

fn first() -> Pos {
    1
}

fn most() -> usize {
    MAX_PAGE_ENTRIES
}

/// The session a run opened, written once before anything else.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ready {
    pub session: Option<SessionId>,
    pub directory: Option<String>,
    pub connection: Option<String>,
    pub model: Option<String>,
    pub context_window: Option<u64>,
}

/// One line of output.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Line {
    Ready {
        ready: Ready,
    },
    Event {
        event: LiveEvent,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream: Option<u64>,
    },
    Result {
        id: Value,
        result: Value,
    },
    Error {
        id: Value,
        error: Fault,
    },
}
