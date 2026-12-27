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
        preview: String::new(),
        disabled: None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::contracts::ControlReply;
    use crate::terminal::InputEvent;
    use crate::terminal::frontend::clock::ManualClock;

    fn core() -> (TerminalCore, Arc<ManualClock>) {
        let clock = Arc::new(ManualClock::new());
        let mut core = TerminalCore::new(100, 24);
        core.set_clock(clock.clone());
        core.on_definitions(Ok(crate::commands::builtin_definitions()));
        (core, clock)
    }

    fn opens_the_list(core: &mut TerminalCore) -> bool {
        core.on_input(InputEvent::Escape)
            .contains(&Effect::RewindList)
    }

    #[test]
    fn a_second_escape_opens_the_list_only_if_it_is_quick() {
        let (mut core, clock) = core();
        assert!(!opens_the_list(&mut core));
        clock.advance(DOUBLE_ESCAPE + Duration::from_millis(1));
        assert!(!opens_the_list(&mut core), "too late");
        clock.advance(DOUBLE_ESCAPE);
        assert!(opens_the_list(&mut core));
        assert!(!opens_the_list(&mut core), "the pair was used up");
    }

    #[test]
    fn escapes_that_do_something_else_do_not_count() {
        let (mut core, _clock) = core();
        // Clearing a draft.
        core.on_input(InputEvent::Char('a'));
        assert!(!opens_the_list(&mut core));
        assert_eq!(core.draft(), "");
        assert!(!opens_the_list(&mut core));
        assert!(opens_the_list(&mut core));
        // Stopping a turn.
        assert!(!opens_the_list(&mut core));
        core.on_control_reply(Ok(ControlReply::Started(1)));
        for _ in 0..3 {
            assert_eq!(
                core.on_input(InputEvent::Escape).first(),
                Some(&Effect::Interrupt(1))
            );
        }
    }

    #[test]
    fn rows_are_newest_first_and_say_what_else_goes() {
        let (mut core, _clock) = core();
        let target = |prompt, text: &str, dropped_prompts| RewindTarget {
            prompt,
            text: text.to_string(),
            fork_at: None,
            dropped_prompts,
        };
        core.on_rewind_targets(Ok(vec![
            target(1, "fix\n  the parser", 0),
            target(2, "again", 1),
        ]));
        let list = core.session_list().unwrap();
        assert_eq!(list.selected_row().unwrap().id, "2");
        assert_eq!(
            list.selected_row().unwrap().detail,
            "prompt 2 · also drops the unanswered prompt before it"
        );
        core.on_input(InputEvent::Down);
        let row = core.session_list().unwrap().selected_row().unwrap();
        assert_eq!(row.title, "fix the parser");
        assert_eq!(
            core.on_input(InputEvent::Enter).first(),
            Some(&Effect::Rewind { prompt: 1 })
        );
        assert!(core.session_list().is_none());
    }

    #[test]
    fn a_session_with_no_prompts_says_so() {
        let (mut core, _clock) = core();
        let effects = core.on_rewind_targets(Ok(Vec::new()));
        assert!(core.session_list().is_none());
        assert!(format!("{effects:?}").contains("nothing to rewind"));
    }
}
