//! The notice that the context is filling up, for the native look, which has
//! no footer to show it (decision 0107).

use super::{Effect, Notice, NoticeLevel, TerminalCore};
use crate::context_usage::{FILLING_PERCENT, percent, short_count};
use crate::contracts::SessionId;
use crate::terminal::frontend::session_port::SessionAppearance;

/// The session that has been told. Nothing is said again until the context
/// drops back under the mark.
#[derive(Clone, Debug, Default)]
pub(super) enum ContextNotice {
    #[default]
    NotShown,
    Shown(Option<SessionId>),
}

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
            self.context_notice = ContextNotice::NotShown;
            return Vec::new();
        }
        if matches!(&self.context_notice, ContextNotice::Shown(session) if session == &self.session)
        {
            return Vec::new();
        }
        self.context_notice = ContextNotice::Shown(self.session.clone());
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{Phase, Snapshot};

    fn snapshot(session: &str) -> Snapshot {
        Snapshot {
            ended_undelivered: None,
            session: Some(session.to_string()),
            turn: None,
            phase: Phase::Idle,
            step: 0,
            attempt: 0,
            through: 0,
            confirmed_through: 0,
            pending_input: Vec::new(),
            partial_reply: String::new(),
            partial_thinking: String::new(),
            provisional_tool: None,
            calls: Vec::new(),
            effort: Default::default(),
        }
    }

    fn filled(used: Option<u64>, window: u64) -> SessionAppearance {
        SessionAppearance {
            context_used: used,
            context_window: Some(window),
            ..SessionAppearance::default()
        }
    }

    fn says(core: &mut TerminalCore, used: Option<u64>, window: u64) -> bool {
        !core.watch_context(&filled(used, window), false).is_empty()
    }

    #[test]
    fn speaks_once_until_the_context_drops_again() {
        let mut core = TerminalCore::new(80, 24);
        // Nothing before the session is attached.
        assert!(!says(&mut core, Some(80_000), 100_000));
        core.on_attached(snapshot("a"));
        assert!(!says(&mut core, Some(79_999), 100_000));
        assert!(says(&mut core, Some(80_000), 100_000));
        assert!(!says(&mut core, Some(95_000), 100_000));
        // Unknown, as after a compaction, is not a drop.
        assert!(!says(&mut core, None, 100_000));
        assert!(!says(&mut core, Some(85_000), 100_000));
        assert!(!says(&mut core, Some(20_000), 100_000));
        assert!(says(&mut core, Some(85_000), 100_000));
        // A larger window brings it under the mark, a smaller one back over.
        assert!(!says(&mut core, Some(85_000), 200_000));
        assert!(says(&mut core, Some(85_000), 100_000));
        // Another session is told for itself.
        core.on_attached(snapshot("b"));
        assert!(says(&mut core, Some(85_000), 100_000));
    }

    #[test]
    fn speaks_once_for_a_session_without_an_id() {
        let mut core = TerminalCore::new(80, 24);
        let mut anonymous = snapshot("a");
        anonymous.session = None;
        core.on_attached(anonymous);
        assert!(says(&mut core, Some(80_000), 100_000));
        assert!(!says(&mut core, Some(85_000), 100_000));
        assert!(!says(&mut core, Some(79_999), 100_000));
        assert!(says(&mut core, Some(85_000), 100_000));
    }

    #[test]
    fn waits_for_the_turn_and_leaves_a_footer_to_it() {
        let mut core = TerminalCore::new(80, 24);
        let mut running = snapshot("a");
        running.turn = Some(1);
        running.phase = Phase::Running;
        core.on_attached(running);
        assert!(!says(&mut core, Some(80_000), 100_000));
        core.on_interrupted(1, 0, None);
        assert!(
            core.watch_context(&filled(Some(80_000), 100_000), true)
                .is_empty()
        );
        assert!(says(&mut core, Some(80_000), 100_000));
    }
}
