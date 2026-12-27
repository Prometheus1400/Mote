//! `/rewind`: the list of earlier prompts, the double Escape that opens it and
//! what a finished rewind leaves on screen.

use std::time::{Duration, Instant};

use super::sessions::{PickerKind, SessionPicker};
use super::{Effect, Notice, NoticeLevel, TerminalCore};
use crate::contracts::{Pos, ResultOf};
use crate::rewind::{RewindTarget, Rewound};
use crate::session_list::clean_label;
use crate::terminal::frontend::list_picker::{ListPicker, ListRow};
use crate::terminal::frontend::styled::truncate_text;

/// How soon a second Escape has to follow the first.
const DOUBLE_ESCAPE: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, Default)]
pub(super) struct RewindState {
    /// The last input, when it was an Escape with nothing else to do.
    pub(super) escape: Option<Instant>,
    /// Said once the session rewound to is on screen.
    notice: Option<String>,
}

impl TerminalCore {
    /// Another input took the place between two Escapes.
    pub fn disarm_rewind(&mut self) {
        self.rewind.escape = None;
    }

    /// Escape while idle with an empty composer. `previous` is when the input
    /// before this one was the same.
    pub(super) fn on_idle_escape(&mut self, previous: Option<Instant>) -> Vec<Effect> {
        let now = self.clock.now();
        if previous.is_some_and(|at| now.saturating_duration_since(at) <= DOUBLE_ESCAPE) {
            // As if typed, so a plugin that replaces the command is used and
            // the same refusals apply.
            return self.submit_command("rewind", "/rewind");
        }
        self.rewind.escape = Some(now);
        Vec::new()
    }

    /// The reply to `/rewind`'s request for the open session's prompts.
    pub fn on_rewind_targets(&mut self, reply: ResultOf<Vec<RewindTarget>>) -> Vec<Effect> {
        let targets = match reply {
            Ok(targets) if targets.is_empty() => {
                self.submitted_text = None;
                return self.on_session_message(Ok("nothing to rewind".to_string()));
            }
            Ok(targets) => targets,
            Err(fault) => return self.on_session_message(Err(fault)),
        };
        self.submitted_text = None;
        let rows = targets
            .iter()
            .enumerate()
            .rev()
            .map(|(index, target)| list_row(index + 1, target))
            .collect();
        self.session_picker = Some(SessionPicker {
            list: ListPicker::new(
                "Rewind · files on disk are not changed",
                "Enter go back to before the prompt · Esc close",
                "nothing to rewind",
                rows,
                String::new(),
            ),
            kind: PickerKind::Rewind,
        });
        vec![self.live()]
    }

    /// The row chosen in the list.
    pub(super) fn rewind_to(&mut self, id: &str) -> Vec<Effect> {
        match id.parse::<Pos>() {
            Ok(prompt) => vec![Effect::Rewind { prompt }, self.live()],
            Err(_) => vec![self.live()],
        }
    }

    /// Put the chosen prompt back in the composer and keep the notice for the
    /// attach that follows.
    pub fn on_rewound(&mut self, rewound: Rewound) {
        self.restore_before_draft(&rewound.draft);
        let original = match rewound.original.as_deref().and_then(clean_label) {
            Some(label) => format!("\"{}\"", truncate_text(&label, 60, true)),
            None => "the original".to_string(),
        };
        self.rewind.notice = Some(format!(
            "rewound · files on disk are not changed · {original} is kept in /resume"
        ));
    }

    /// The notice of a finished rewind, placed after the history it shows.
    pub(super) fn rewind_notice(&mut self, through: Pos) -> Vec<Effect> {
        let Some(text) = self.rewind.notice.take() else {
            return Vec::new();
        };
        let effects = self.notice(Notice::mote(text, NoticeLevel::Info));
        if let Some(notice) = self.replay_notices.last_mut() {
            notice.after = through;
        }
        effects
    }
}

fn list_row(number: usize, target: &RewindTarget) -> ListRow {
    let mut detail = format!("prompt {number}");
    match target.dropped_prompts {
        0 => {}
        1 => detail.push_str(" · also drops the unanswered prompt before it"),
        dropped => detail.push_str(&format!(
            " · also drops {dropped} unanswered prompts before it"
        )),
    }
    ListRow {
        id: target.prompt.to_string(),
        title: clean_label(&target.text).unwrap_or_else(|| "(empty prompt)".to_string()),
        detail,
        disabled: None,
    }
}
