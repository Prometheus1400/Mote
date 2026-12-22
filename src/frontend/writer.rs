//! Terminal output behind a sink trait so the core is testable with a
//! capturing writer. Two kinds of writes are traced separately:
//!
//! - **committed** lines enter native scrollback exactly once and are
//!   never rewritten (Decision 0019);
//! - **live** lines redraw only the live region (Decision 0048), so a
//!   spinner tick costs one live write and zero committed writes.
//!
//! The real sink is an inline Ratatui terminal: committed lines go
//! through `insert_before`, live lines draw in the inline viewport,
//! and the viewer uses the alternate screen. Commits issued while the
//! viewer is open are buffered and flushed, in order, on return.

use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::{Paragraph, Widget};

use crate::terminal::frontend::clock::Clock;

#[derive(Clone, Debug, PartialEq)]
pub enum WriteKind {
    /// Lines appended to native scrollback (printed once, immutable).
    Committed,
    /// Lines drawn in the live region (redrawn freely).
    Live,
    /// Lines drawn in the alternate-screen viewer.
    Viewer,
    EnterViewer,
    ExitViewer,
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

pub trait OutputSink: Send {
    fn commit(&mut self, lines: &[String]) -> io::Result<()>;
    fn live(&mut self, lines: &[String]) -> io::Result<()>;
    fn enter_viewer(&mut self) -> io::Result<()>;
    fn viewer(&mut self, lines: &[String]) -> io::Result<()>;
    fn exit_viewer(&mut self) -> io::Result<()>;
    fn resize(&mut self, width: u16, height: u16) -> io::Result<()>;
    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }
    /// The last live frame's drawn geometry: `(first_row_y,
    /// start_index, drawn_rows)` — the absolute terminal row at
    /// which the frame's line `start_index` was drawn, and how
    /// many of its lines were actually drawn (clipping applied).
    /// Pointer routing maps clicks through this, never through
    /// guessed viewport arithmetic.
    fn last_live_area(&self) -> Option<(u16, usize, usize)> {
        None
    }
    /// Enable or disable pointer (mouse) capture. Off by
    /// default so native terminal scrollback/selection keeps
    /// working; the loop enables it only while the host has
    /// registered interactive (focusable) views.
    fn set_pointer_capture(&mut self, _enabled: bool) -> io::Result<()> {
        Ok(())
    }
}

/// Capturing writer for tests: records every write with its kind and
/// the injected clock's instant. This is the render trace the phase
/// exit evidence asks for (spinner redraws vs. committed writes).
pub struct CaptureSink {
    trace: Arc<Mutex<Vec<TraceEntry>>>,
    clock: Arc<dyn Clock>,
    pointer_capture_calls: Arc<Mutex<Vec<bool>>>,
}

impl CaptureSink {
    pub fn new(clock: Arc<dyn Clock>) -> CaptureSink {
        CaptureSink {
            trace: Arc::new(Mutex::new(Vec::new())),
            clock,
            pointer_capture_calls: Arc::new(Mutex::new(Vec::new())),
        }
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
        self.trace
            .lock()
            .expect("capture trace lock poisoned")
            .push(TraceEntry {
                kind,
                lines: lines.to_vec(),
                at: self.clock.now(),
            });
    }
}

impl OutputSink for CaptureSink {
    fn commit(&mut self, lines: &[String]) -> io::Result<()> {
        self.record(WriteKind::Committed, lines);
        Ok(())
    }

    fn live(&mut self, lines: &[String]) -> io::Result<()> {
        self.record(WriteKind::Live, lines);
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

    fn enter_viewer(&mut self) -> io::Result<()> {
        self.record(WriteKind::EnterViewer, &[]);
        Ok(())
    }

    fn viewer(&mut self, lines: &[String]) -> io::Result<()> {
        self.record(WriteKind::Viewer, lines);
        Ok(())
    }

    fn exit_viewer(&mut self) -> io::Result<()> {
        self.record(WriteKind::ExitViewer, &[]);
        Ok(())
    }

    fn resize(&mut self, width: u16, height: u16) -> io::Result<()> {
        self.record(WriteKind::Resize { width, height }, &[]);
        Ok(())
    }
}

/// Real inline terminal on top of crossterm + Ratatui.
pub struct RatatuiSink<W: Write> {
    terminal: Terminal<CrosstermBackend<W>>,
    live_lines: Vec<String>,
    pending_commits: Vec<String>,
    in_viewer: bool,
    clear_live_first: bool,
    /// Geometry of the last drawn live frame:
    /// `(first_row_y, start_index, drawn_rows)`.
    last_live: Option<(u16, usize, usize)>,
    pointer_capture: bool,
    /// Configured inline cap: the live area never grows past it,
    /// whatever height a resize reports.
    cap_height: u16,
    /// Effective live height: `min(reported, cap)`, at least 1.
    /// Live draws clip to the last `height` lines so the composer
    /// (the final line) can never be pushed out of the viewport
    /// by a tall resize.
    height: u16,
}

impl<W: Write> RatatuiSink<W> {
    pub fn new(writer: W, inline_height: u16) -> io::Result<RatatuiSink<W>> {
        let cap_height = inline_height.max(1);
        let backend = CrosstermBackend::new(writer);
        let options = ratatui::TerminalOptions {
            viewport: ratatui::Viewport::Inline(cap_height),
        };
        let terminal = Terminal::with_options(backend, options)?;
        Ok(RatatuiSink {
            terminal,
            live_lines: Vec::new(),
            pending_commits: Vec::new(),
            in_viewer: false,
            clear_live_first: false,
            last_live: None,
            pointer_capture: false,
            cap_height,
            height: cap_height,
        })
    }

    /// Effective live height after the last resize (or at start).
    pub fn height(&self) -> u16 {
        self.height
    }

    fn clamp_height(&self, reported: u16) -> u16 {
        clamp_height(self.cap_height, reported)
    }

    /// The last `height` lines: the composer is always the final
    /// live line, so clipping keeps it visible while older live
    /// lines (above the viewport, i.e. in scrollback room) drop.
    fn clipped<'a>(&self, lines: &'a [String]) -> &'a [String] {
        clip_lines(lines, self.height)
    }

    fn draw_live(&mut self) -> io::Result<()> {
        let lines: Vec<String> = self.clipped(&self.live_lines.clone()).to_vec();
        let start = self.live_lines.len() - lines.len();
        self.draw_lines_at(&lines, Some(start))
    }

    fn draw_lines(&mut self, lines: &[String]) -> io::Result<()> {
        self.draw_lines_at(lines, None)
    }

    fn draw_lines_at(&mut self, lines: &[String], live_start: Option<usize>) -> io::Result<()> {
        let owned: Vec<String> = lines.to_vec();
        let drawn_y = std::cell::Cell::new(0u16);
        let drawn_rows = std::cell::Cell::new(0usize);
        self.terminal.draw(|frame| {
            let area = frame.area();
            drawn_y.set(area.y);
            drawn_rows.set((area.height as usize).min(owned.len()));
            let text = owned.join("\n");
            Paragraph::new(text).render(area, frame.buffer_mut());
        })?;
        if let Some(start) = live_start {
            self.last_live = Some((drawn_y.get(), start, drawn_rows.get()));
        }
        Ok(())
    }

    fn flush_commits(&mut self) -> io::Result<()> {
        if self.pending_commits.is_empty() {
            return Ok(());
        }
        let lines = std::mem::take(&mut self.pending_commits);
        let height = lines.len() as u16;
        let owned = lines.clone();
        self.terminal.insert_before(height, |buf: &mut Buffer| {
            let area = Rect {
                x: 0,
                y: 0,
                width: buf.area.width,
                height: height.min(buf.area.height),
            };
            Paragraph::new(owned.join("\n")).render(area, buf);
        })?;
        Ok(())
    }
}

/// Effective live height for a reported terminal height under an
/// inline cap: at most the cap, at least one row.
fn clamp_height(cap: u16, reported: u16) -> u16 {
    reported.min(cap).max(1)
}

/// The last `limit` lines of a live frame (see `RatatuiSink`).
fn clip_lines(lines: &[String], limit: u16) -> &[String] {
    let limit = limit as usize;
    if lines.len() > limit {
        &lines[lines.len() - limit..]
    } else {
        lines
    }
}

impl<W: Write + Send> OutputSink for RatatuiSink<W> {
    fn commit(&mut self, lines: &[String]) -> io::Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        if self.in_viewer {
            // Committed scrollback stays untouched by the viewer;
            // new stable output is emitted in order on return.
            self.pending_commits.extend(lines.iter().cloned());
            return Ok(());
        }
        self.pending_commits.extend(lines.iter().cloned());
        self.flush_commits()?;
        // Starting below existing output after a resize whose effect
        // on the live position is uncertain.
        if self.clear_live_first {
            self.clear_live_first = false;
        }
        self.draw_live()
    }

    fn live(&mut self, lines: &[String]) -> io::Result<()> {
        self.live_lines = lines.to_vec();
        if self.in_viewer {
            return Ok(());
        }
        if self.clear_live_first {
            self.terminal.clear()?;
            self.clear_live_first = false;
        }
        self.draw_live()
    }

    fn last_live_area(&self) -> Option<(u16, usize, usize)> {
        self.last_live
    }

    fn set_pointer_capture(&mut self, enabled: bool) -> io::Result<()> {
        if self.pointer_capture == enabled {
            return Ok(());
        }
        self.pointer_capture = enabled;
        if enabled {
            crossterm::execute!(
                self.terminal.backend_mut(),
                crossterm::event::EnableMouseCapture
            )?;
        } else {
            crossterm::execute!(
                self.terminal.backend_mut(),
                crossterm::event::DisableMouseCapture
            )?;
        }
        Ok(())
    }

    fn enter_viewer(&mut self) -> io::Result<()> {
        crossterm::execute!(
            self.terminal.backend_mut(),
            crossterm::terminal::EnterAlternateScreen
        )?;
        self.terminal.clear()?;
        self.in_viewer = true;
        Ok(())
    }

    fn viewer(&mut self, lines: &[String]) -> io::Result<()> {
        if !self.in_viewer {
            return Ok(());
        }
        self.draw_lines(lines)
    }

    fn exit_viewer(&mut self) -> io::Result<()> {
        if !self.in_viewer {
            return Ok(());
        }
        crossterm::execute!(
            self.terminal.backend_mut(),
            crossterm::terminal::LeaveAlternateScreen
        )?;
        self.in_viewer = false;
        self.terminal.clear()?;
        self.flush_commits()?;
        self.draw_live()
    }

    fn resize(&mut self, _width: u16, height: u16) -> io::Result<()> {
        // Enforce the effective height: a taller terminal does not
        // grow the live area past the inline cap, leaving the rows
        // above it for native scrollback (and the composer inside
        // the viewport the terminal actually has).
        self.height = self.clamp_height(height);
        self.terminal.autoresize()?;
        // The live region's position may be uncertain after a resize;
        // start below existing output on the next frame. Committed
        // rows above the viewport are never rewritten.
        self.clear_live_first = true;
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        if self.in_viewer {
            self.exit_viewer()?;
        }
        // Mouse capture must not outlive the terminal session:
        // leaving it on would keep the user's shell reporting
        // pointer events. No-op when already disabled.
        if self.pointer_capture {
            self.set_pointer_capture(false)?;
        }
        self.terminal.show_cursor()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_height_clamps_to_cap_and_clip_keeps_composer() {
        // Pure helpers: constructing a RatatuiSink needs a TTY.
        assert_eq!(clamp_height(3, 50), 3, "tall terminal stays at cap");
        assert_eq!(clamp_height(3, 2), 2);
        assert_eq!(clamp_height(3, 0), 1);
        // Live clipping keeps the last lines, composer included.
        let lines: Vec<String> = ["a", "b", "c", "> draft"].map(str::to_string).to_vec();
        assert_eq!(clip_lines(&lines, 3), &lines[1..]);
        assert_eq!(clip_lines(&lines, 2), &lines[2..]);
        assert_eq!(clip_lines(&lines, 9), &lines[..]);
    }
}
