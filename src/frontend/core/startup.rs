//! The startup view. It is live above the composer while the session is
//! empty. Once the session has something else to show it is written to
//! scrollback, once, and every redraw puts it back above the history.

use crate::contracts::SessionId;
use crate::terminal::frontend::spacing::BlockKind;
use crate::terminal::frontend::styled::StyledLine;

use super::TerminalCore;

#[derive(Default)]
enum StartupScrollback {
    #[default]
    Unwritten,
    Written(Option<SessionId>),
}

#[derive(Default)]
pub(super) struct Startup {
    /// As last drawn, for the session on screen.
    rows: Vec<StyledLine>,
    /// The session whose view is in scrollback.
    written: StartupScrollback,
    pub(super) dismissed: bool,
}

impl Startup {
    /// Another session has its own view.
    pub(super) fn switch_session(&mut self) {
        self.rows.clear();
        self.dismissed = false;
    }
}

impl TerminalCore {
    /// The view is live: the session is new and has nothing else to show.
    pub fn startup_active(&self) -> bool {
        self.started
            && self.session_fresh
            && self.startup_empty
            && !self.startup.dismissed
            && !self.startup_written()
            && self.active_turn.is_none()
    }

    /// The view of the session on screen is in scrollback.
    pub(crate) fn startup_written(&self) -> bool {
        matches!(&self.startup.written, StartupScrollback::Written(session) if session == &self.session)
    }

    pub(crate) fn set_startup_rows(&mut self, rows: Vec<StyledLine>) {
        self.startup.rows = rows;
    }

    pub(crate) fn live_startup_rows(&self) -> Vec<StyledLine> {
        if self.startup_active() {
            self.startup.rows.clone()
        } else {
            Vec::new()
        }
    }

    pub(super) fn dismiss_startup(&mut self) {
        self.startup.dismissed = true;
    }

    /// The view's rows for scrollback, the first time it is no longer live.
    /// Placing any other block takes them first, so that they stay above it.
    pub(crate) fn take_startup(&mut self) -> Option<Vec<StyledLine>> {
        if self.startup_active() || self.startup_written() || self.startup.rows.is_empty() {
            return None;
        }
        self.startup.written = StartupScrollback::Written(self.session.clone());
        let rows = self.startup.rows.clone();
        Some(self.place_commit(BlockKind::Startup, rows))
    }

    /// What a redraw prints above the history, with the gap below it.
    pub(super) fn startup_heading(&self) -> Vec<StyledLine> {
        if !self.startup_written() || self.startup.rows.is_empty() {
            return Vec::new();
        }
        let mut rows = self.startup.rows.clone();
        rows.resize(
            rows.len() + self.transcript_style.gap,
            StyledLine::default(),
        );
        rows
    }
}
