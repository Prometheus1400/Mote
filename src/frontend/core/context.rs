//! The notice that the context is filling up, for the native look, which has
//! no footer to show it (decision 0107).

use super::{Effect, Notice, NoticeLevel, TerminalCore};
use crate::context_usage::{FILLING_PERCENT, percent, short_count};
use crate::contracts::SessionId;
use crate::terminal::frontend::session_port::SessionAppearance;

/// The session that has been told. Nothing is said again until the context
/// drops back under the mark.
#[derive(Clone, Debug, Default)]
pub(super) struct ContextNotice(Option<Option<SessionId>>);

impl TerminalCore {
    /// Say once that the context passed [`FILLING_PERCENT`]. This waits until
    /// no turn runs and history is printed, so the notice follows the reply
    /// that filled it and the user can act on it. A `footer` shows the number
    /// itself, so it gets no notice.
    pub fn watch_context(&mut self, appearance: &SessionAppearance, footer: bool) -> Vec<Effect> {
        if footer || !self.started || !self.paging_done || self.active_turn.is_some() {
            return Vec::new();
        }
        let (Some(used), Some(window)) = (appearance.context_used, appearance.context_window)
        else {
            return Vec::new();
        };
        let Some(percent) = percent(used, window) else {
            return Vec::new();
        };
        if percent < FILLING_PERCENT {
            self.context_notice.0 = None;
            return Vec::new();
        }
        if self.context_notice.0.as_ref() == Some(&self.session) {
            return Vec::new();
        }
        self.context_notice.0 = Some(self.session.clone());
        self.notice(Notice::mote(
            format!(
                "context {percent}% full ({} of {}) · /compact shortens it, /new starts fresh",
                short_count(used),
                short_count(window)
            ),
            NoticeLevel::Info,
        ))
    }
}
