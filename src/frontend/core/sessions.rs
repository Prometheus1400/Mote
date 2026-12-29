//! `/resume`, `/new`, `/name`, `/session`, `/rewind` and `/quit`, and the
//! session list.

use super::{Effect, Notice, NoticeLevel, TerminalCore, command_rest};
use crate::commands::{COMMAND_RELOAD, queued_would_be_lost};
use crate::contracts::{Fault, ResultOf, SessionId};
use crate::session_list::{SessionMatch, SessionRow, age, find_session};
use crate::terminal::frontend::input::InputEvent;
use crate::terminal::frontend::list_picker::{ListPicker, ListRow};
use crate::terminal::frontend::render::fault_label;

/// The open session list or `/rewind` list.
#[derive(Clone, Debug)]
pub(super) struct SessionPicker {
    pub(super) list: ListPicker,
    pub(super) kind: PickerKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PickerKind {
    /// Saved sessions, of this directory or of every one.
    Resume { all_directories: bool },
    /// Earlier prompts of the open session.
    Rewind,
}

pub(super) fn is_session_command(name: &str) -> bool {
    matches!(
        name,
        "resume" | "rewind" | "new" | "name" | "session" | "quit" | "exit"
    )
}

impl TerminalCore {
    /// The open session list, for focused tests.
    pub fn session_list(&self) -> Option<&ListPicker> {
        self.session_picker.as_ref().map(|picker| &picker.list)
    }

    pub(super) fn submit_session_command(&mut self, name: &str, original: &str) -> Vec<Effect> {
        let text = command_rest(original, name).trim().to_string();
        if matches!(name, "resume" | "rewind" | "new")
            && let Some(reason) = self.cannot_leave_session()
        {
            // The command stays in the composer, ready to send again.
            self.post_notice(reason, NoticeLevel::Warning);
            return vec![self.live()];
        }
        self.take_draft();
        self.submitted_text = Some(original.trim_end().to_string());
        let given = (!text.is_empty()).then_some(text);
        let effect = match name {
            "resume" => Effect::SessionList {
                all_directories: given.is_some(),
                query: given,
            },
            "rewind" => Effect::RewindList,
            "new" => Effect::SessionNew { title: given },
            "name" => Effect::SessionName { title: given },
            "session" => Effect::SessionInfo,
            _ => {
                self.quit = true;
                return vec![Effect::Quit];
            }
        };
        vec![effect, self.live()]
    }

    /// Open the list at launch. A `query` several sessions share filters it.
    pub fn open_sessions(&mut self, query: String) -> Vec<Effect> {
        let query = (!query.is_empty()).then_some(query);
        vec![Effect::SessionList {
            all_directories: query.is_some(),
            query,
        }]
    }

    fn cannot_leave_session(&self) -> Option<String> {
        if self.active_turn.is_some() {
            return Some("finish or interrupt the current turn first".to_string());
        }
        queued_would_be_lost(self.pending_input.len())
    }

    /// Say why an invoked command failed. `/reload` refuses for queued
    /// messages inside the operation itself, and that reads as it does for
    /// `/new`.
    pub(super) fn post_invoke_fault(&mut self, name: &str, fault: Fault) {
        match fault {
            // With messages queued a reload gets no further than that check.
            Fault::Invalid(reason) if name == COMMAND_RELOAD && !self.pending_input.is_empty() => {
                self.post_notice(reason, NoticeLevel::Warning);
            }
            fault => self.post_notice(fault_label(&fault), NoticeLevel::Error),
        }
    }

    /// The rows for `/resume`. With a `query` this looks for one session and
    /// opens the list only when several share the name. `now` is Unix time in
    /// milliseconds.
    pub fn on_session_rows(
        &mut self,
        all_directories: bool,
        query: Option<String>,
        now: i64,
        reply: ResultOf<Vec<SessionRow>>,
    ) -> Vec<Effect> {
        let rows = match reply {
            Ok(rows) => rows,
            Err(fault) => return self.session_command_failed(fault_label(&fault)),
        };
        if let Some(query) = &query {
            match find_session(&rows, query) {
                SessionMatch::One(id) => return self.switch_to(&rows, &id),
                SessionMatch::None => {
                    return self
                        .session_command_failed(format!("no session has the ID or name {query}"));
                }
                SessionMatch::Many => {}
            }
        }
        self.submitted_text = None;
        // Ctrl+A in the open list keeps what was typed.
        let filter = self
            .session_picker
            .take()
            .map(|picker| picker.list.query().to_string())
            .or(query)
            .unwrap_or_default();
        let (title, hint, empty) = if all_directories {
            (
                "Resume session · every directory",
                "Enter open · Ctrl+A this directory · Esc close",
                "no saved sessions",
            )
        } else {
            (
                "Resume session · this directory",
                "Enter open · Ctrl+A every directory · Esc close",
                "no saved sessions for this directory",
            )
        };
        let rows = rows
            .iter()
            .map(|row| list_row(row, all_directories, now))
            .collect();
        self.session_picker = Some(SessionPicker {
            list: ListPicker::new(title, hint, empty, rows, filter),
            kind: PickerKind::Resume { all_directories },
        });
        vec![self.live()]
    }

    fn switch_to(&mut self, rows: &[SessionRow], id: &SessionId) -> Vec<Effect> {
        let row = rows.iter().find(|row| row.descriptor.id == *id);
        if row.is_some_and(|row| row.current) {
            self.submitted_text = None;
            return self.with_notice("this session is already open", NoticeLevel::Info);
        }
        vec![Effect::SessionSwitch { id: id.clone() }, self.live()]
    }

    fn with_notice(&mut self, text: impl Into<String>, level: NoticeLevel) -> Vec<Effect> {
        let mut effects = self.notice(Notice::mote(text.into(), level));
        effects.push(self.live());
        effects
    }

    /// Say why, and put the typed command back.
    fn session_command_failed(&mut self, reason: String) -> Vec<Effect> {
        if let Some(text) = self.submitted_text.take() {
            self.restore_before_draft(&text);
        }
        self.with_notice(reason, NoticeLevel::Error)
    }

    /// Reply to a switch or `/new`. `reopened` says the previous session was
    /// closed and opened again, so it has to be attached again too.
    pub fn on_session_switched(&mut self, reply: ResultOf<()>, reopened: bool) -> Vec<Effect> {
        let (switched, mut effects) = match reply {
            Ok(()) => {
                self.submitted_text = None;
                (true, vec![self.live()])
            }
            Err(fault) => (false, self.session_command_failed(fault_label(&fault))),
        };
        if switched || reopened {
            effects.push(Effect::Attach);
        }
        effects
    }

    /// Reply to `/name` and `/session`: the text to show.
    pub fn on_session_message(&mut self, reply: ResultOf<String>) -> Vec<Effect> {
        match reply {
            Ok(text) => {
                self.submitted_text = None;
                self.with_notice(text, NoticeLevel::Info)
            }
            Err(fault) => self.session_command_failed(fault_label(&fault)),
        }
    }

    pub(super) fn on_session_picker_input(&mut self, input: InputEvent) -> Vec<Effect> {
        let Some(picker) = &mut self.session_picker else {
            return Vec::new();
        };
        let kind = picker.kind;
        let list = &mut picker.list;
        match input {
            InputEvent::Resize { width, height } => {
                self.width = width.max(1);
                self.height = height.max(1);
                let resize = Effect::Resize {
                    width: self.width,
                    height: self.height,
                };
                return vec![resize, self.live()];
            }
            InputEvent::Char(c) => list.push_query(&c.to_string()),
            InputEvent::Paste(text) => list.push_query(&text),
            InputEvent::Backspace | InputEvent::Delete => list.pop_query(),
            InputEvent::Up => list.move_selection(-1),
            InputEvent::Down => list.move_selection(1),
            InputEvent::PageUp => list.move_selection(-10),
            InputEvent::PageDown => list.move_selection(10),
            InputEvent::Home => list.select_first(),
            InputEvent::End => list.select_last(),
            InputEvent::Key(stroke) if stroke.key == "ctrl+a" => {
                let PickerKind::Resume { all_directories } = kind else {
                    return Vec::new();
                };
                return vec![Effect::SessionList {
                    all_directories: !all_directories,
                    query: None,
                }];
            }
            InputEvent::Enter => {
                let Some(row) = list.selected_row().cloned() else {
                    return Vec::new();
                };
                if let Some(reason) = row.disabled {
                    return self.with_notice(reason, NoticeLevel::Warning);
                }
                self.session_picker = None;
                if kind == PickerKind::Rewind {
                    return self.rewind_to(&row.id);
                }
                if self.session.as_deref() == Some(row.id.as_str()) {
                    return vec![self.live()];
                }
                return vec![Effect::SessionSwitch { id: row.id }, self.live()];
            }
            InputEvent::Escape | InputEvent::InterruptKey => self.session_picker = None,
            _ => return Vec::new(),
        }
        vec![self.live()]
    }
}

fn list_row(row: &SessionRow, with_directory: bool, now: i64) -> ListRow {
    let descriptor = &row.descriptor;
    let directory = descriptor.directory.display().to_string();
    let mut details = Vec::new();
    if let Some(updated_at) = descriptor.updated_at {
        details.push(age(now, updated_at));
    }
    if descriptor.lineage.parent.is_some() {
        details.push("fork".to_string());
    }
    if row.current {
        details.push("open now".to_string());
    }
    if with_directory {
        details.push(directory.clone());
    }
    ListRow {
        id: descriptor.id.clone(),
        title: row.label().to_string(),
        detail: details.join(" · "),
        preview: String::new(),
        disabled: row
            .missing_directory
            .then(|| format!("{directory} no longer exists")),
    }
}
