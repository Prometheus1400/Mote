//! The wait between two model requests, and `/retry`.

use std::time::Instant;

use super::{Effect, NoticeLevel, TerminalCore};
use crate::contracts::{ControlReply, Fault, ResultOf, RetryWait, TurnId};
use crate::terminal::frontend::render::report::{countdown_seconds, retry_line};
use crate::terminal::frontend::styled::{self, Span, StyledLine, Token, tokens};

/// A request waiting to be sent again.
#[derive(Clone, Debug)]
pub(super) struct Countdown {
    turn: TurnId,
    deadline: Instant,
    wait: RetryWait,
}

impl TerminalCore {
    pub(super) fn start_countdown(&mut self, turn: TurnId, wait: Option<RetryWait>) {
        self.countdown = wait.map(|wait| Countdown {
            turn,
            deadline: self.clock.now() + wait.delay,
            wait,
        });
    }

    /// The wait being counted down and when it ends. It is over once the
    /// request is due, whether or not that has answered.
    pub fn retry_wait(&self) -> Option<(&RetryWait, Instant)> {
        let countdown = self.countdown.as_ref()?;
        (self.active_turn == Some(countdown.turn) && self.clock.now() < countdown.deadline)
            .then_some((&countdown.wait, countdown.deadline))
    }

    /// Mote's own row while waiting.
    pub(super) fn countdown_rows(&self, width: usize) -> Vec<StyledLine> {
        let Some((wait, due)) = self.retry_wait() else {
            return Vec::new();
        };
        let left = due.saturating_duration_since(self.clock.now());
        let seconds = countdown_seconds(left);
        let indent = " ".repeat(self.transcript_style.gutter);
        let line = StyledLine::new(vec![Span::new(
            format!("{indent}{} · Esc to stop", retry_line(wait, seconds)),
            Token::new(tokens::TEXT_MUTED),
        )]);
        styled::wrap_styled_line(&line, width.max(1))
    }

    pub(super) fn submit_retry(&mut self) -> Vec<Effect> {
        if self.active_turn.is_some() {
            self.post_notice(
                "finish or interrupt the current turn first",
                NoticeLevel::Warning,
            );
            return vec![self.live()];
        }
        let command = self.take_draft();
        self.submitted_text = Some(command);
        self.prompt_sent = Some(self.clock.now());
        vec![Effect::RetryTurn, self.live()]
    }

    /// Reply to `/retry`.
    pub fn on_retry_reply(&mut self, reply: ResultOf<ControlReply>) -> Vec<Effect> {
        match reply {
            // A refusal is about the history, so the command is not put back.
            Err(Fault::Invalid(reason)) => {
                self.prompt_sent = None;
                self.submitted_text = None;
                self.post_notice(reason, NoticeLevel::Warning);
                vec![self.live()]
            }
            reply => self.on_control_reply(reply),
        }
    }
}
