//! Leaving Mote: what asks for a second press before it happens.

use std::time::{Duration, Instant};

use super::{Effect, NoticeLevel, TerminalCore};
use crate::terminal::frontend::input::InputEvent;
use crate::terminal::frontend::styled::{Span, StyledLine, Token, tokens, wrap_styled_line};

/// How long "again to exit" stays armed.
const QUIT_WINDOW: Duration = Duration::from_secs(2);

/// What the user did to leave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QuitGesture {
    CtrlC,
    CtrlD,
    Command,
}

/// A first quit gesture, waiting for the second.
#[derive(Clone, Debug)]
pub(super) struct QuitArm {
    at: Instant,
    hint: String,
}

impl TerminalCore {
    /// Ctrl+C always asks twice. Ctrl+D and `/quit` ask twice only when
    /// queued messages would be lost, which are not saved. A second gesture
    /// may be any of the three.
    pub(super) fn request_quit(&mut self, gesture: QuitGesture) -> Vec<Effect> {
        let queued = self.pending_input.len();
        if (queued == 0 && gesture != QuitGesture::CtrlC) || self.quit_hint().is_some() {
            self.quit = true;
            return vec![Effect::Quit];
        }
        let again = match gesture {
            QuitGesture::CtrlC => "Ctrl+C",
            QuitGesture::CtrlD => "Ctrl+D",
            QuitGesture::Command => "/quit",
        };
        // The action comes first, so a narrow terminal cuts the count.
        let hint = match queued {
            0 => format!("Press {again} again to exit"),
            1 => format!("{again} again to exit · 1 queued message will be lost"),
            n => format!("{again} again to exit · {n} queued messages will be lost"),
        };
        // `/quit` stays in the composer, which hides the placeholder.
        if gesture == QuitGesture::Command {
            self.post_notice(hint.clone(), NoticeLevel::Warning);
        }
        self.quit_armed = Some(QuitArm {
            at: self.clock.now(),
            hint,
        });
        vec![self.live()]
    }

    /// The "again to exit" text while it is armed.
    pub(super) fn quit_hint(&self) -> Option<&str> {
        self.quit_armed
            .as_ref()
            .filter(|arm| self.clock.now().duration_since(arm.at) < QUIT_WINDOW)
            .map(|arm| arm.hint.as_str())
    }

    /// The hint as rows of its own, where no placeholder can show it.
    pub(super) fn quit_hint_rows(&self) -> Vec<StyledLine> {
        self.quit_hint().map_or_else(Vec::new, |hint| {
            let line = StyledLine::new(vec![Span::new(
                hint.to_string(),
                Token::new(tokens::TEXT_MUTED),
            )]);
            wrap_styled_line(&line, self.width())
        })
    }

    /// Anything but a second press withdraws "again to exit". The UI bridge
    /// calls this too, because a plugin may take a key before the core sees it.
    pub(crate) fn withdraw_quit(&mut self, input: &InputEvent) {
        let keeps = match input {
            InputEvent::Tick
            | InputEvent::Resize { .. }
            | InputEvent::Pointer(_)
            | InputEvent::InterruptKey => true,
            InputEvent::Key(stroke) => stroke.key == "ctrl+d",
            // The keys that send `/quit` a second time.
            InputEvent::Enter | InputEvent::FollowUpSubmit => {
                self.composer.draft().starts_with('/')
            }
            _ => false,
        };
        if !keeps {
            self.quit_armed = None;
        }
    }
}
