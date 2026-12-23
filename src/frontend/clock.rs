//! Injectable clock. The event loop schedules spinner ticks and inline
//! transcript reflow from the clock; tests inject [`ManualClock`] and
//! advance it explicitly so no test sleeps or reads wall time.
//!
//! The reflow scheduler is adapted from Codex's
//! `codex-rs/tui/src/transcript_reflow.rs`
//! (openai/codex commit 16dc7ef1e1e334790a685683969d64c4190d66e7).
//! Modifications for Mote: scheduling takes the injected clock's `now`,
//! compares full terminal geometry rather than width alone, and uses the
//! transcript row-budget state independently of terminal-specific caps.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Wait for terminal geometry to settle before rebuilding inline rows.
pub const TRANSCRIPT_REFLOW_DEBOUNCE: Duration = Duration::from_millis(75);

pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
}

/// Real clock backed by [`Instant::now`].
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// Deterministic clock for tests: time only moves when advanced.
pub struct ManualClock {
    state: Arc<Mutex<Instant>>,
}

impl ManualClock {
    pub fn new() -> ManualClock {
        ManualClock {
            state: Arc::new(Mutex::new(Instant::now())),
        }
    }

    pub fn advance(&self, duration: Duration) {
        *self.state.lock().expect("manual clock lock poisoned") += duration;
    }
}

impl Default for ManualClock {
    fn default() -> ManualClock {
        ManualClock::new()
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        *self.state.lock().expect("manual clock lock poisoned")
    }
}

/// Terminal dimensions captured for a reflow request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TranscriptGeometry {
    pub width: u16,
    pub height: u16,
}

impl TranscriptGeometry {
    pub fn new(width: u16, height: u16) -> Self {
        TranscriptGeometry {
            width: width.max(1),
            height: height.max(1),
        }
    }
}

/// Debounced inline transcript rebuild state.
#[derive(Debug, Default)]
pub struct TranscriptReflowState {
    last_observed: Option<TranscriptGeometry>,
    pending_until: Option<Instant>,
}

impl TranscriptReflowState {
    /// Record an observed terminal geometry, returning whether a previous
    /// geometry changed. The first observation establishes the baseline.
    pub fn note_geometry(&mut self, width: u16, height: u16) -> bool {
        let geometry = TranscriptGeometry::new(width, height);
        let previous = self.last_observed.replace(geometry);
        previous.is_some_and(|previous| previous != geometry)
    }

    /// Schedule a rebuild after 75 ms of quiet. Repeated resize events push
    /// the deadline out so a drag rebuilds once at the final geometry.
    pub fn schedule_debounced(&mut self, now: Instant) {
        self.pending_until = Some(now + TRANSCRIPT_REFLOW_DEBOUNCE);
    }

    pub fn pending_is_due(&self, now: Instant) -> bool {
        self.pending_until.is_some_and(|deadline| now >= deadline)
    }

    pub fn pending_until(&self) -> Option<Instant> {
        self.pending_until
    }

    pub fn clear_pending_reflow(&mut self) {
        self.pending_until = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_geometry_does_not_invalidate_a_baseline() {
        let mut state = TranscriptReflowState::default();
        assert!(!state.note_geometry(80, 24));
        assert!(state.note_geometry(60, 24));
        assert!(state.note_geometry(60, 30));
        assert!(!state.note_geometry(60, 30));
    }

    #[test]
    fn debounce_extends_the_deadline_to_the_latest_event() {
        let start = Instant::now();
        let mut state = TranscriptReflowState::default();
        state.schedule_debounced(start);
        let first = state.pending_until().expect("pending");
        assert_eq!(first, start + Duration::from_millis(75));
        assert!(!state.pending_is_due(start + Duration::from_millis(74)));

        state.schedule_debounced(start + Duration::from_millis(20));
        let second = state.pending_until().expect("pending");
        assert!(second > first);
        assert!(!state.pending_is_due(first));
        assert!(state.pending_is_due(second));
    }

    #[test]
    fn clearing_discards_a_pending_deadline() {
        let start = Instant::now();
        let mut state = TranscriptReflowState::default();
        state.schedule_debounced(start);
        state.clear_pending_reflow();
        assert_eq!(state.pending_until(), None);
        assert!(!state.pending_is_due(start + Duration::from_secs(60)));
    }
}
