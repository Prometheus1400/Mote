//! The sink for tests. It draws nothing, and records every write with its
//! kind and the injected clock's instant.

use super::OutputSink;
use crate::sanitize::sanitize_text;
use crate::terminal::frontend::clock::Clock;
use crate::terminal::frontend::graphics;
use crate::terminal::frontend::program_status::{ProgramStatus, StatusReport, StatusWriter};
use crate::terminal::frontend::styled::{self, StyledLine, sanitize_styled_lines};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone, Debug, PartialEq)]
pub enum WriteKind {
    /// Lines appended to native scrollback.
    Committed,
    /// Complete retained transcript rows supplied to the replacement
    /// operation. Never counted as an ordinary commit.
    Replaced,
    /// Lines drawn in the live region (redrawn freely).
    Live,
    Resize {
        width: u16,
        height: u16,
    },
}

/// One traced write. Tests compare kinds and text, never timing.
#[derive(Clone, Debug, PartialEq)]
pub struct TraceEntry {
    pub kind: WriteKind,
    pub lines: Vec<String>,
    pub at: Instant,
}

/// Typed capture of one write, retaining semantic spans and resolved
/// presentation input for cell snapshots. Plain `TraceEntry` remains the
/// compatibility projection.
#[derive(Clone, Debug, PartialEq)]
pub struct TypedTraceEntry {
    pub kind: WriteKind,
    pub lines: Vec<StyledLine>,
    pub at: Instant,
}

/// Capturing writer for tests: records every write with its kind and
/// the injected clock's instant. This is the render trace the phase
/// exit evidence asks for (spinner redraws vs. committed writes).
pub struct CaptureSink {
    trace: Arc<Mutex<Vec<TraceEntry>>>,
    typed: Arc<Mutex<Vec<TypedTraceEntry>>>,
    clock: Arc<dyn Clock>,
    pointer_capture_calls: Arc<Mutex<Vec<bool>>>,
    image_cell: Option<graphics::Cell>,
    status: StatusWriter,
    statuses: Arc<Mutex<Vec<StatusReport>>>,
}

impl CaptureSink {
    pub fn new(clock: Arc<dyn Clock>) -> CaptureSink {
        CaptureSink {
            trace: Arc::new(Mutex::new(Vec::new())),
            typed: Arc::new(Mutex::new(Vec::new())),
            clock,
            pointer_capture_calls: Arc::new(Mutex::new(Vec::new())),
            image_cell: None,
            status: StatusWriter::default(),
            statuses: Default::default(),
        }
    }

    /// Shared handle on the status reports a terminal would have been given.
    pub fn status_handle(&self) -> Arc<Mutex<Vec<StatusReport>>> {
        Arc::clone(&self.statuses)
    }

    fn clear_status(&mut self) -> io::Result<()> {
        if self.status.clear(&mut io::sink())? {
            self.statuses.lock().unwrap().push(StatusReport::Clear);
        }
        Ok(())
    }

    /// Stand for a terminal that shows images.
    pub fn with_images(mut self) -> CaptureSink {
        self.image_cell = Some(graphics::Cell::default());
        self
    }

    /// Shared handle so a test can assert capture enable/disable
    /// calls (gating + exit cleanup) after the sink moved into
    /// the event loop.
    pub fn pointer_capture_handle(&self) -> Arc<Mutex<Vec<bool>>> {
        Arc::clone(&self.pointer_capture_calls)
    }

    pub fn trace(&self) -> Vec<TraceEntry> {
        self.trace
            .lock()
            .expect("capture trace lock poisoned")
            .clone()
    }

    /// Shared handle so a test can inspect the trace after the sink
    /// has moved into the event loop.
    pub fn trace_handle(&self) -> Arc<Mutex<Vec<TraceEntry>>> {
        Arc::clone(&self.trace)
    }

    /// Typed semantic trace alongside the plain compatibility trace.
    pub fn typed_trace(&self) -> Vec<TypedTraceEntry> {
        self.typed
            .lock()
            .expect("typed trace lock poisoned")
            .clone()
    }

    pub fn typed_trace_handle(&self) -> Arc<Mutex<Vec<TypedTraceEntry>>> {
        Arc::clone(&self.typed)
    }

    pub fn styled_replaced(&self) -> Vec<StyledLine> {
        self.typed_trace()
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Replaced)
            .map(|entry| entry.lines.clone())
            .unwrap_or_default()
    }

    pub fn styled_live(&self) -> Vec<StyledLine> {
        self.typed_trace()
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Live)
            .map(|entry| entry.lines.clone())
            .unwrap_or_default()
    }

    pub fn committed(&self) -> Vec<String> {
        self.trace()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .flat_map(|entry| entry.lines.clone())
            .collect()
    }

    pub fn committed_writes(&self) -> usize {
        self.trace()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .count()
    }

    pub fn replaced_writes(&self) -> usize {
        self.trace()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Replaced)
            .count()
    }

    /// Resulting retained transcript after folding commits and explicit
    /// replacements in write order. Live writes do not alter it.
    pub fn transcript(&self) -> Vec<String> {
        let mut rows = Vec::new();
        for entry in self.trace() {
            match entry.kind {
                WriteKind::Committed => rows.extend(entry.lines),
                WriteKind::Replaced => rows = entry.lines,
                _ => {}
            }
        }
        rows
    }

    /// Styled counterpart of [`CaptureSink::transcript`].
    pub fn styled_transcript(&self) -> Vec<StyledLine> {
        let mut rows = Vec::new();
        for entry in self.typed_trace() {
            match entry.kind {
                WriteKind::Committed => rows.extend(entry.lines),
                WriteKind::Replaced => rows = entry.lines,
                _ => {}
            }
        }
        rows
    }

    pub fn live_writes(&self) -> usize {
        self.trace()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Live)
            .count()
    }

    pub fn last_live(&self) -> Vec<String> {
        self.trace()
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Live)
            .map(|entry| entry.lines.clone())
            .unwrap_or_default()
    }

    fn record(&self, kind: WriteKind, lines: &[String]) {
        let lines: Vec<String> = lines.iter().map(|line| sanitize_text(line)).collect();
        self.trace
            .lock()
            .expect("capture trace lock poisoned")
            .push(TraceEntry {
                kind: kind.clone(),
                lines,
                at: self.clock.now(),
            });
        self.typed
            .lock()
            .expect("typed trace lock poisoned")
            .push(TypedTraceEntry {
                kind,
                lines: Vec::new(),
                at: self.clock.now(),
            });
    }

    fn record_styled(&mut self, kind: WriteKind, lines: &[StyledLine]) {
        let clean = sanitize_styled_lines(lines);
        self.record(kind, &styled::to_plain_lines(&clean));
        if let Some(entry) = self
            .typed
            .lock()
            .expect("typed trace lock poisoned")
            .last_mut()
        {
            entry.lines = clean;
        }
    }
}

impl OutputSink for CaptureSink {
    fn report_status(&mut self, status: ProgramStatus) -> io::Result<()> {
        if self.status.report(&mut io::sink(), status)? {
            self.statuses
                .lock()
                .unwrap()
                .push(StatusReport::State(status));
        }
        Ok(())
    }

    fn keep_status(&mut self) {
        self.status.keep();
    }

    fn suspend(&mut self) -> io::Result<()> {
        self.clear_status()
    }

    fn finish(&mut self) -> io::Result<()> {
        self.clear_status()
    }

    fn image_cell(&self) -> Option<graphics::Cell> {
        self.image_cell
    }

    fn commit(&mut self, lines: &[String]) -> io::Result<()> {
        self.commit_styled(&styled::from_plain_lines(lines))
    }

    fn live(&mut self, lines: &[String]) -> io::Result<()> {
        self.live_styled(&styled::from_plain_lines(lines))
    }

    fn commit_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.record_styled(WriteKind::Committed, lines);
        Ok(())
    }

    fn replace_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.record_styled(WriteKind::Replaced, lines);
        Ok(())
    }

    fn live_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.record_styled(WriteKind::Live, lines);
        Ok(())
    }

    fn last_live_area(&self) -> Option<(u16, usize, usize)> {
        // Test geometry: the recorded frame drawn from row 0,
        // unclipped.
        let trace = self.trace.lock().unwrap();
        trace
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Live)
            .map(|entry| (0, 0, entry.lines.len()))
    }

    fn set_pointer_capture(&mut self, enabled: bool) -> io::Result<()> {
        self.pointer_capture_calls.lock().unwrap().push(enabled);
        Ok(())
    }

    fn resize(&mut self, width: u16, height: u16) -> io::Result<()> {
        self.record(WriteKind::Resize { width, height }, &[]);
        Ok(())
    }
}
