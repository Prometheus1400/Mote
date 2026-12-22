//! Injectable input. The core consumes [`InputEvent`]s; tests feed a
//! [`QueueInput`], the real terminal feeds events translated from
//! crossterm's event stream.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use crossterm::event::{Event, EventStream, KeyCode, KeyEventKind, KeyModifiers};
use futures_util::StreamExt;

use crate::contracts::Pending;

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
    Resize {
        width: u16,
        height: u16,
    },
    /// Spinner/animation tick. Produced by the loop's clock timer in
    /// the real terminal and queued directly in tests.
    Tick,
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
                        // Unmapped events (mouse, focus, key release)
                        // do not reach the core.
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
            Some(match key.code {
                KeyCode::Char('c') if ctrl => InputEvent::InterruptKey,
                KeyCode::Char('t') if ctrl => InputEvent::OpenViewer,
                KeyCode::Char(c) if !ctrl && !alt => InputEvent::Char(c),
                KeyCode::Enter if alt => InputEvent::FollowUpSubmit,
                KeyCode::Enter if !ctrl => InputEvent::Enter,
                KeyCode::Backspace => InputEvent::Backspace,
                KeyCode::Delete => InputEvent::Delete,
                KeyCode::Left => InputEvent::Left,
                KeyCode::Right => InputEvent::Right,
                KeyCode::Home => InputEvent::Home,
                KeyCode::End => InputEvent::End,
                KeyCode::Up => InputEvent::Up,
                KeyCode::Down => InputEvent::Down,
                KeyCode::PageUp => InputEvent::PageUp,
                KeyCode::PageDown => InputEvent::PageDown,
                KeyCode::Esc => InputEvent::Escape,
                KeyCode::Tab | KeyCode::BackTab => InputEvent::Tab,
                KeyCode::F(2) => InputEvent::OpenViewer,
                _ => return None,
            })
        }
        Event::Resize(width, height) => Some(InputEvent::Resize { width, height }),
        Event::Paste(text) => Some(InputEvent::Paste(text)),
        _ => None,
    }
}
