//! Injectable input. The core consumes [`InputEvent`]s; tests feed a
//! [`QueueInput`], the real terminal feeds events translated from
//! crossterm's event stream.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use crossterm::event::{
    Event, EventStream, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use futures_util::StreamExt;

use super::composer::KeyStroke;

use crate::contracts::Pending;

/// Canonical key shown by `/help` for inserting an explicit newline.
/// Enter (and raw CR) remains submit; LF inserts a newline.
pub const NEWLINE_KEY: &str = "ctrl+j";

/// One frontend-level input. Editor-internal keys (Vim modes, menus)
/// stay in the composer handling; only these cross into core actions.
#[derive(Clone, Debug, PartialEq)]
pub enum InputEvent {
    Char(char),
    Paste(String),
    Enter,
    /// Explicit follow-up submission (Alt+Enter in the real terminal).
    FollowUpSubmit,
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    Up,
    Down,
    PageUp,
    PageDown,
    Escape,
    /// Ctrl-C. Interpretation (clear draft / interrupt turn / quit)
    /// is the core's, based on draft and phase.
    InterruptKey,
    /// Open the transcript viewer (F2 or Ctrl-T in the real terminal).
    OpenViewer,
    /// Tab: command/argument completion in the composer.
    Tab,
    /// A rich modified key the legacy variants cannot express
    /// (`ctrl+f`, `alt+x`, `shift+tab`, `ctrl+enter`, `f5`,
    /// modified arrows, ...). The loop routes it through the
    /// composer/extension shortcut stages when a UI host is
    /// present; without a host the core ignores it.
    Key(KeyStroke),
    /// A pointer press/release/wheel over the live area, in
    /// terminal cell coordinates (0-based column/row).
    Pointer(PointerInput),
    Resize {
        width: u16,
        height: u16,
    },
    /// Spinner/animation tick. Produced by the loop's clock timer in
    /// the real terminal and queued directly in tests.
    Tick,
}

/// One pointer action in terminal coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointerInput {
    pub column: u16,
    pub row: u16,
    pub kind: PointerKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerKind {
    Down(MouseButton),
    Up(MouseButton),
    ScrollUp,
    ScrollDown,
}

pub trait InputSource: Send {
    fn next(&mut self) -> Pending<'_, Option<InputEvent>>;
}

/// FIFO queue input for tests and scripted drivers.
pub struct QueueInput {
    events: Arc<Mutex<VecDeque<InputEvent>>>,
}

impl QueueInput {
    pub fn new(events: impl IntoIterator<Item = InputEvent>) -> QueueInput {
        QueueInput {
            events: Arc::new(Mutex::new(events.into_iter().collect())),
        }
    }

    pub fn push(&self, event: InputEvent) {
        self.events
            .lock()
            .expect("queue input lock poisoned")
            .push_back(event);
    }

    pub fn len(&self) -> usize {
        self.events.lock().expect("queue input lock poisoned").len()
    }
}

impl InputSource for QueueInput {
    fn next(&mut self) -> Pending<'_, Option<InputEvent>> {
        let events = Arc::clone(&self.events);
        Box::pin(async move {
            events
                .lock()
                .expect("queue input lock poisoned")
                .pop_front()
        })
    }
}

/// Live input over a second handle: events pushed from another task
/// (used by tests that drive the running loop).
#[derive(Clone)]
pub struct SharedQueueInput {
    events: Arc<Mutex<VecDeque<InputEvent>>>,
    notify: Arc<tokio::sync::Notify>,
}

impl SharedQueueInput {
    pub fn new() -> SharedQueueInput {
        SharedQueueInput {
            events: Arc::new(Mutex::new(VecDeque::new())),
            notify: Arc::new(tokio::sync::Notify::new()),
        }
    }

    pub fn push(&self, event: InputEvent) {
        self.events
            .lock()
            .expect("shared queue input lock poisoned")
            .push_back(event);
        self.notify.notify_one();
    }
}

impl Default for SharedQueueInput {
    fn default() -> SharedQueueInput {
        SharedQueueInput::new()
    }
}

impl InputSource for SharedQueueInput {
    fn next(&mut self) -> Pending<'_, Option<InputEvent>> {
        let events = Arc::clone(&self.events);
        let notify = Arc::clone(&self.notify);
        Box::pin(async move {
            loop {
                let notified = notify.notified();
                tokio::pin!(notified);
                // Register interest before re-checking the queue so
                // a push racing the check cannot be missed; the
                // re-check also covers a permit stored by an
                // earlier `notify_one` with no waiter.
                let _ = notified.as_mut().enable();
                let event = events
                    .lock()
                    .expect("shared queue input lock poisoned")
                    .pop_front();
                match event {
                    Some(event) => return Some(event),
                    None => notified.await,
                }
            }
        })
    }
}

/// Real input: crossterm events translated as they arrive.
pub struct CrosstermInput {
    stream: EventStream,
}

impl CrosstermInput {
    pub fn new() -> CrosstermInput {
        CrosstermInput {
            stream: EventStream::new(),
        }
    }
}

impl InputSource for CrosstermInput {
    fn next(&mut self) -> Pending<'_, Option<InputEvent>> {
        Box::pin(async move {
            loop {
                match self.stream.next().await {
                    Some(Ok(event)) => {
                        if let Some(input) = translate(event) {
                            return Some(input);
                        }
                        // Unmapped events (focus, key release, pointer
                        // motion) do not reach the core.
                    }
                    Some(Err(_)) | None => return None,
                }
            }
        })
    }
}

fn translate(event: Event) -> Option<InputEvent> {
    match event {
        Event::Key(key) => {
            if key.kind == KeyEventKind::Release {
                return None;
            }
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            let alt = key.modifiers.contains(KeyModifiers::ALT);
            let meta = key.modifiers.contains(KeyModifiers::META);
            let shift = key.modifiers.contains(KeyModifiers::SHIFT);
            let plain = !key.modifiers.intersects(
                KeyModifiers::CONTROL
                    | KeyModifiers::ALT
                    | KeyModifiers::SHIFT
                    | KeyModifiers::META,
            );
            // Legacy mappings first: unmodified keys and the
            // reserved interrupt/viewer/follow-up chords keep their
            // historical variants so no-host behavior is unchanged.
            // The loop converts them back to strokes (`ctrl+c`, ...)
            // when a UI host is present.
            let legacy = match key.code {
                KeyCode::Char('c') if ctrl && !alt => Some(InputEvent::InterruptKey),
                KeyCode::Char('t') if ctrl && !alt => Some(InputEvent::OpenViewer),
                // Keep the two line endings distinct: LF inserts a
                // newline, while CR (and Enter, or terminal Ctrl-M)
                // submits. Ctrl-J is the terminal chord for LF.
                KeyCode::Char('j') if ctrl && !alt && !shift && !meta => {
                    Some(InputEvent::Char('\n'))
                }
                KeyCode::Char('m') if ctrl && !alt && !shift && !meta => Some(InputEvent::Enter),
                KeyCode::Char('\n') if !alt && !meta => Some(InputEvent::Char('\n')),
                KeyCode::Char('\r') if !alt && !meta => Some(InputEvent::Enter),
                KeyCode::Char(c)
                    if !ctrl && !alt && !key.modifiers.contains(KeyModifiers::META) =>
                {
                    Some(InputEvent::Char(c))
                }
                KeyCode::Enter if alt && !ctrl => Some(InputEvent::FollowUpSubmit),
                KeyCode::Enter if plain => Some(InputEvent::Enter),
                KeyCode::Backspace if plain => Some(InputEvent::Backspace),
                KeyCode::Delete if plain => Some(InputEvent::Delete),
                KeyCode::Left if plain => Some(InputEvent::Left),
                KeyCode::Right if plain => Some(InputEvent::Right),
                KeyCode::Home if plain => Some(InputEvent::Home),
                KeyCode::End if plain => Some(InputEvent::End),
                KeyCode::Up if plain => Some(InputEvent::Up),
                KeyCode::Down if plain => Some(InputEvent::Down),
                KeyCode::PageUp if plain => Some(InputEvent::PageUp),
                KeyCode::PageDown if plain => Some(InputEvent::PageDown),
                KeyCode::Esc if plain => Some(InputEvent::Escape),
                KeyCode::Tab if plain => Some(InputEvent::Tab),
                KeyCode::F(2) if plain => Some(InputEvent::OpenViewer),
                _ => None,
            };
            if let Some(legacy) = legacy {
                return Some(legacy);
            }
            //Everything else crosses as one rich stroke so the
            // shortcut stages see the exact modifiers (decision
            // 0023/0052): `ctrl+f`, `alt+x`, `shift+tab`,
            // `ctrl+enter`, `f5`, `ctrl+left`, ...
            // BackTab denotes shift+tab even when the terminal omits
            // the SHIFT modifier bit.
            let shift = shift || key.code == KeyCode::BackTab;
            let mut name = String::new();
            for (present, part) in [
                (ctrl, "ctrl"),
                (alt, "alt"),
                (shift, "shift"),
                (key.modifiers.contains(KeyModifiers::META), "meta"),
            ] {
                if present {
                    name.push_str(part);
                    name.push('+');
                }
            }
            let base = match key.code {
                KeyCode::Char(c) => c.to_string(),
                KeyCode::Enter => "enter".to_string(),
                KeyCode::Backspace => "backspace".to_string(),
                KeyCode::Delete => "delete".to_string(),
                KeyCode::Left => "left".to_string(),
                KeyCode::Right => "right".to_string(),
                KeyCode::Home => "home".to_string(),
                KeyCode::End => "end".to_string(),
                KeyCode::Up => "up".to_string(),
                KeyCode::Down => "down".to_string(),
                KeyCode::PageUp => "pageup".to_string(),
                KeyCode::PageDown => "pagedown".to_string(),
                KeyCode::Esc => "escape".to_string(),
                KeyCode::Tab | KeyCode::BackTab => "tab".to_string(),
                KeyCode::F(n) => format!("f{n}"),
                KeyCode::Insert => "insert".to_string(),
                _ => return None,
            };
            name.push_str(&base);
            Some(InputEvent::Key(KeyStroke::new(&name)))
        }
        Event::Mouse(mouse) => {
            let kind = match mouse.kind {
                MouseEventKind::Down(button) => PointerKind::Down(button),
                MouseEventKind::Up(button) => PointerKind::Up(button),
                MouseEventKind::ScrollUp => PointerKind::ScrollUp,
                MouseEventKind::ScrollDown => PointerKind::ScrollDown,
                MouseEventKind::Drag(_) | MouseEventKind::Moved => {
                    return None;
                }
                _ => return None,
            };
            Some(InputEvent::Pointer(PointerInput {
                column: mouse.column,
                row: mouse.row,
                kind,
            }))
        }
        Event::Resize(width, height) => Some(InputEvent::Resize { width, height }),
        Event::Paste(text) => Some(InputEvent::Paste(text)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEvent, MouseEvent};

    fn key(code: KeyCode, modifiers: KeyModifiers) -> Option<InputEvent> {
        translate(Event::Key(KeyEvent::new(code, modifiers)))
    }

    fn rich(name: &str) -> Option<InputEvent> {
        Some(InputEvent::Key(KeyStroke::new(name)))
    }

    #[test]
    fn legacy_mappings_preserved() {
        let none = KeyModifiers::NONE;
        assert_eq!(key(KeyCode::Char('a'), none), Some(InputEvent::Char('a')));
        assert_eq!(
            key(KeyCode::Char('A'), KeyModifiers::SHIFT),
            Some(InputEvent::Char('A'))
        );
        assert_eq!(
            key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            Some(InputEvent::InterruptKey)
        );
        assert_eq!(
            key(KeyCode::Char('t'), KeyModifiers::CONTROL),
            Some(InputEvent::OpenViewer)
        );
        assert_eq!(key(KeyCode::Enter, none), Some(InputEvent::Enter));
        assert_eq!(
            key(KeyCode::Enter, KeyModifiers::ALT),
            Some(InputEvent::FollowUpSubmit)
        );
        assert_eq!(key(KeyCode::Tab, none), Some(InputEvent::Tab));
        assert_eq!(key(KeyCode::Esc, none), Some(InputEvent::Escape));
        assert_eq!(key(KeyCode::F(2), none), Some(InputEvent::OpenViewer));
    }

    #[test]
    fn newline_and_submit_keep_cr_lf_distinct() {
        let none = KeyModifiers::NONE;
        assert_eq!(
            key(KeyCode::Char('j'), KeyModifiers::CONTROL),
            Some(InputEvent::Char('\n'))
        );
        assert_eq!(key(KeyCode::Char('\n'), none), Some(InputEvent::Char('\n')));
        assert_eq!(
            key(KeyCode::Char('m'), KeyModifiers::CONTROL),
            Some(InputEvent::Enter)
        );
        assert_eq!(key(KeyCode::Char('\r'), none), Some(InputEvent::Enter));
        assert_eq!(key(KeyCode::Enter, none), Some(InputEvent::Enter));
    }

    #[test]
    fn rich_modified_keys_carry_modifiers() {
        assert_eq!(
            key(KeyCode::Char('f'), KeyModifiers::CONTROL),
            rich("ctrl+f")
        );
        assert_eq!(key(KeyCode::Char('x'), KeyModifiers::ALT), rich("alt+x"));
        assert_eq!(
            key(KeyCode::BackTab, KeyModifiers::SHIFT),
            rich("shift+tab")
        );
        assert_eq!(
            key(KeyCode::Enter, KeyModifiers::CONTROL),
            rich("ctrl+enter")
        );
        assert_eq!(key(KeyCode::F(5), KeyModifiers::NONE), rich("f5"));
        assert_eq!(key(KeyCode::Left, KeyModifiers::CONTROL), rich("ctrl+left"));
        assert_eq!(
            key(
                KeyCode::Char('G'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT
            ),
            rich("ctrl+shift+g")
        );
    }

    #[test]
    fn mouse_press_and_wheel_become_pointer() {
        let down = translate(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 3,
            row: 7,
            modifiers: KeyModifiers::NONE,
        }));
        assert_eq!(
            down,
            Some(InputEvent::Pointer(PointerInput {
                column: 3,
                row: 7,
                kind: PointerKind::Down(MouseButton::Left),
            }))
        );
        let wheel = translate(Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        }));
        assert_eq!(
            wheel,
            Some(InputEvent::Pointer(PointerInput {
                column: 0,
                row: 0,
                kind: PointerKind::ScrollUp,
            }))
        );
    }
}
