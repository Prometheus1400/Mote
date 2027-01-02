//! Terminal output behind a sink trait so the core is testable with a
//! capturing writer. Two kinds of writes are traced separately:
//!
//! - **committed** lines enter native scrollback exactly once (Decision
//!   0019); explicit **replaced** rows rebuild the retained transcript
//!   and are traced separately from commits;
//! - **live** lines redraw only the live region (Decision 0048), so a
//!   spinner tick costs one live write and zero committed writes.
//!
//! The real sink is an inline crossterm/Ratatui renderer: committed
//! history starts at the top, the live frame follows it immediately,
//! and unused rows stay below. Committed rows enter native scrollback
//! once.
//!
//! Live-frame replacement is cursor-relative so native resize reflow
//! and scrollback restoration are respected without rewriting
//! committed rows. The viewport and history-insertion approach adapt
//! openai/codex at 16dc7ef1e1e334790a685683969d64c4190d66e7
//! (`codex-rs/tui/src/insert_history.rs` and
//! `codex-rs/tui/src/tui/scrollback.rs`). Full-screen live frames clear
//! before scrolling so stale rows never enter scrollback.

use crate::sanitize::sanitize_text;
use crate::terminal::frontend::graphics;
use std::collections::HashSet;
use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crossterm::queue;
use crossterm::style::{Attribute, Colors, SetAttribute, SetColors};
use crossterm::terminal::{
    BeginSynchronizedUpdate, Clear as CtsClear, ClearType as CtsClearType, EndSynchronizedUpdate,
};
use ratatui::backend::{Backend, ClearType, CrosstermBackend, IntoCrossterm, WindowSize};
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::{Position, Rect, Size};
use ratatui::style::{Color as RatColor, Modifier, Style};

use crate::terminal::frontend::clock::Clock;
use crate::terminal::frontend::link::{self, OpenLink};
use crate::terminal::frontend::program_status::{
    ProgramStatus, StatusRecord, StatusReport, StatusWriter,
};
use crate::terminal::frontend::styled::{
    self, Color, Palette, ResolvedStyle, StyledLine, sanitize_styled_lines,
};
use crate::terminal::frontend::terminal_modes::TerminalModes;

mod caret;
mod diff;
mod frame;

use frame::LiveFrame;

pub(crate) use caret::restore_after_panic;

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
pub trait OutputSink: Send {
    fn commit(&mut self, lines: &[String]) -> io::Result<()>;
    fn live(&mut self, lines: &[String]) -> io::Result<()>;
    fn resize(&mut self, width: u16, height: u16) -> io::Result<()>;
    /// Give the terminal to another program: remove the live region and
    /// leave every mode this sink owns. Until [`OutputSink::resume`], output
    /// is kept rather than written until resume.
    fn suspend(&mut self) -> io::Result<()> {
        Ok(())
    }
    /// Take the terminal back and write the kept output. The caller draws
    /// the next live frame. Returns the terminal size when the sink knows it.
    fn resume(&mut self) -> io::Result<Option<(u16, u16)>> {
        Ok(None)
    }
    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }
    /// Tell the terminal where the program stands, when that changed. The
    /// record is cleared before the sink gives up the terminal, and written
    /// again when this is next called after `resume`.
    fn report_status(&mut self, _status: ProgramStatus) -> io::Result<()> {
        Ok(())
    }
    /// Leave the last report in the terminal when this sink ends.
    fn keep_status(&mut self) {}
    /// The size of a cell, when this output can show images in its rows.
    fn image_cell(&self) -> Option<graphics::Cell> {
        None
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
    /// working; the loop enables it only while a view has focus.
    fn set_pointer_capture(&mut self, _enabled: bool) -> io::Result<()> {
        Ok(())
    }
    /// Install the active theme palette. Sinks that do not project colors
    /// (capture/testing sinks) return false; an explicitly configured
    /// palette also wins over theme injection. Returns whether accepted.
    fn set_palette(&mut self, _palette: Box<dyn Palette + Send + Sync>) -> bool {
        false
    }
    /// Report the terminal's color capability to a concrete sink.
    fn set_color_capability(
        &mut self,
        _capability: crate::terminal::frontend::theme::ColorCapability,
    ) {
    }
    /// Styled output seam. Defaults project through the plain methods
    /// above so existing sinks and test fakes keep working unchanged.
    fn commit_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.commit(&styled::to_plain_lines(lines))
    }
    /// Replace the retained inline transcript with complete rows
    /// rendered at the current width. Custom sinks that do not
    /// implement terminal replay keep their existing output intact:
    /// the default is a no-op and never appends a second copy.
    fn replace_styled(&mut self, _lines: &[StyledLine]) -> io::Result<()> {
        Ok(())
    }
    /// Replace the retained inline transcript and draw the live frame that
    /// will follow it, so the replacement can reserve the right rows for it.
    /// Sinks that model the inline screen override this to draw both in one
    /// operation; others record or emit them in order.
    fn replace_styled_with_live(
        &mut self,
        lines: &[StyledLine],
        live: &[StyledLine],
    ) -> io::Result<()> {
        self.replace_styled(lines)?;
        self.live_styled(live)
    }
    fn live_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.live(&styled::to_plain_lines(lines))
    }
    /// Commit one or more styled batches and immediately replace the live
    /// frame with `live`. Default records each commit batch separately and
    /// then draws the live frame, preserving sink trace boundaries. Inline
    /// sinks may override to avoid redrawing a stale live frame between the
    /// commit and the refreshed frame.
    fn commit_styled_with_live(
        &mut self,
        commits: &[Vec<StyledLine>],
        live: &[StyledLine],
    ) -> io::Result<()> {
        for commit in commits {
            self.commit_styled(commit)?;
        }
        self.live_styled(live)
    }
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

/// Cursor-tracking wrapper around [`CrosstermBackend`].
///
/// Ratatui's inline viewport asks the backend for the cursor
/// position when it is created, again on every resize, and again on
/// every `clear`. The stock backend answers each ask by writing
/// `ESC[6n` and polling for a reply for up to two seconds; a
/// terminal that never answers device-status reports (Rex on macOS
/// is one) therefore killed startup outright, and would stall
/// later asks the same way.
///
/// This wrapper never queries the terminal at all — startup stays
/// instant on every terminal, responding or not, and no input is
/// ever consumed by a reply wait. The first ask instead puts the
/// cursor at a known position unilaterally: it clears the visible
/// screen (`ESC[2J` only — scrollback is preserved, never purged
/// Translate crossterm's 256-color sequences for the 16 basic colors to
/// classic SGR codes when the terminal advertises only 16-color support.
struct BasicAnsiWriter<W: Write> {
    inner: W,
    basic: Arc<std::sync::atomic::AtomicBool>,
    pending: Vec<u8>,
}

impl<W: Write> BasicAnsiWriter<W> {
    fn transform(&mut self, bytes: &[u8], at_end: bool) -> Vec<u8> {
        self.pending.extend_from_slice(bytes);
        let mut out = Vec::with_capacity(self.pending.len());
        let mut index = 0;
        while index < self.pending.len() {
            if self.pending[index] != 0x1b {
                if let Some(next) = self.pending[index..].iter().position(|b| *b == 0x1b) {
                    out.extend_from_slice(&self.pending[index..index + next]);
                    index += next;
                } else {
                    out.extend_from_slice(&self.pending[index..]);
                    index = self.pending.len();
                }
                continue;
            }
            // CSI ... m is the only sequence carrying colors we rewrite.
            if index + 1 >= self.pending.len() {
                break;
            }
            if self.pending[index + 1] != b'[' {
                out.push(0x1b);
                index += 1;
                continue;
            }
            let end = self.pending[index + 2..]
                .iter()
                .position(|b| (0x40..=0x7e).contains(b))
                .map(|offset| index + 2 + offset);
            let Some(end) = end else {
                break;
            };
            if self.pending[end] != b'm' {
                out.extend_from_slice(&self.pending[index..=end]);
                index = end + 1;
                continue;
            }
            let params = std::str::from_utf8(&self.pending[index + 2..end]).unwrap_or("");
            let mut converted = Vec::new();
            let mut parts = params.split(';').peekable();
            let mut changed = false;
            while let Some(part) = parts.next() {
                if (part == "38" || part == "48") && parts.peek() == Some(&"5") {
                    parts.next();
                    if let Some(value) = parts.next().and_then(|v| v.parse::<u8>().ok()) {
                        if value < 16 {
                            let code = if part == "38" {
                                if value < 8 {
                                    30 + value
                                } else {
                                    90 + value - 8
                                }
                            } else if value < 8 {
                                40 + value
                            } else {
                                100 + value - 8
                            };
                            converted.push(code.to_string());
                            changed = true;
                            continue;
                        }
                        converted.push(format!("38;5;{value}"));
                        changed = true;
                        continue;
                    }
                }
                converted.push(part.to_string());
            }
            out.extend_from_slice(b"\x1b[");
            if changed {
                let params = converted.join(";");
                out.extend_from_slice(params.as_bytes());
            } else {
                out.extend_from_slice(&self.pending[index + 2..end]);
            }
            out.push(b'm');
            index = end + 1;
        }
        if index < self.pending.len() && !at_end {
            self.pending.drain(..index);
        } else {
            self.pending.clear();
        }
        out
    }
}

impl<W: Write> Write for BasicAnsiWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let out = if self.basic.load(std::sync::atomic::Ordering::Relaxed) {
            self.transform(buf, false)
        } else {
            self.pending.clear();
            buf.to_vec()
        };
        self.inner.write_all(&out)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// The backend, which never queries the terminal for the cursor, so startup is
/// instant on every terminal. The first time the position is asked for, it
/// clears the visible screen (`ESC[2J` only — scrollback is never purged
/// with `ESC[3J`) and homes the cursor to the top-left, then
/// reports that position. The inline viewport therefore anchors
/// at the top of the screen instead of a screenful of blank
/// scroll below the previous output. Anything worth keeping from
/// before startup (provider/session lines, diagnostics) must be
/// handed to the sink as startup lines and committed after this
/// anchor, so it lands in scrollback above the live prompt
/// rather than being erased with the visible screen. After the
/// anchor, every answer comes from tracked state: every
/// cursor-moving backend operation updates the tracked position,
/// and resize-free output keeps it current.
pub struct TrackedBackend<W: Write> {
    inner: CrosstermBackend<BasicAnsiWriter<W>>,
    basic_ansi: Arc<std::sync::atomic::AtomicBool>,
    /// Last known cursor position, established by the first
    /// clear+home anchor and updated by every move.
    cursor: Option<Position>,
    /// Test seam: report this size instead of querying the terminal.
    size_override: Option<Size>,
}

impl<W: Write> TrackedBackend<W> {
    pub fn new(writer: W) -> TrackedBackend<W> {
        let basic_ansi = Arc::new(std::sync::atomic::AtomicBool::new(false));
        TrackedBackend {
            inner: CrosstermBackend::new(BasicAnsiWriter {
                inner: writer,
                basic: Arc::clone(&basic_ansi),
                pending: Vec::new(),
            }),
            basic_ansi,
            cursor: None,
            size_override: None,
        }
    }

    fn set_basic_ansi(&mut self, basic: bool) {
        self.basic_ansi
            .store(basic, std::sync::atomic::Ordering::Relaxed);
    }

    fn flush(&mut self) -> io::Result<()> {
        Write::flush(&mut self.inner)
    }

    fn known_size(&self) -> Option<Size> {
        self.size_override
            .or_else(|| Backend::size(&self.inner).ok())
    }

    /// Clear the visible screen and home the cursor to the
    /// top-left, then report that position. Without a position
    /// query the starting row is unknowable; clearing only the
    /// visible screen (`ESC[2J`, never a scrollback purge) puts
    /// the cursor at a known row without a screenful of blank
    /// scroll, and scrollback above the live area stays intact.
    fn anchor_at_top(&mut self) -> io::Result<Position> {
        Backend::clear_region(&mut self.inner, ClearType::All)?;
        let pos = Position { x: 0, y: 0 };
        Backend::set_cursor_position(&mut self.inner, pos)?;
        Write::flush(&mut self.inner)?;
        self.cursor = Some(pos);
        Ok(pos)
    }

    /// Reset scroll region/styles, home, clear the visible screen and, on
    /// terminals that support it, purge saved rows before homing again.
    /// Adapted from openai/codex at
    /// 16dc7ef1e1e334790a685683969d64c4190d66e7
    /// (`codex-rs/tui/src/custom_terminal.rs::clear_scrollback_and_visible_screen_ansi`,
    /// used by `tui.rs::clear_for_replay`). Mote writes the same sequence
    /// through tracked cursor state so the next replay starts at home without
    /// a cursor query; known non-purging terminals omit `CSI 3J` and use
    /// visible-only redraw.
    fn clear_for_replay(&mut self, purge_scrollback: bool) -> io::Result<()> {
        const PURGE: &[u8] = b"\x1b[r\x1b[0m\x1b[H\x1b[2J\x1b[3J\x1b[H";
        const VISIBLE_ONLY: &[u8] = b"\x1b[r\x1b[0m\x1b[H\x1b[2J\x1b[H";
        Write::write_all(
            self,
            if purge_scrollback {
                PURGE
            } else {
                VISIBLE_ONLY
            },
        )?;
        self.cursor = Some(Position { x: 0, y: 0 });
        Ok(())
    }
}

impl<W: Write> Write for TrackedBackend<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Write::write(&mut self.inner, buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Write::flush(&mut self.inner)
    }
}

impl<W: Write> Backend for TrackedBackend<W> {
    type Error = io::Error;

    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let mut last = None;
        Backend::draw(
            &mut self.inner,
            content.map(|(x, y, cell)| {
                last = Some((x, y));
                (x, y, cell)
            }),
        )?;
        if let Some((x, y)) = last {
            // Printing one cell leaves the cursor one step right of
            // it, held on the last column when the cell is the
            // final one. Only the row is load-bearing for the
            // inline viewport math; the column is best-effort.
            let max_x = self
                .known_size()
                .map(|size| size.width.saturating_sub(1))
                .unwrap_or(u16::MAX);
            self.cursor = Some(Position {
                x: x.saturating_add(1).min(max_x),
                y,
            });
        }
        Ok(())
    }

    fn append_lines(&mut self, n: u16) -> io::Result<()> {
        Backend::append_lines(&mut self.inner, n)?;
        if let Some(pos) = self.cursor {
            // Each LF moves one row down; at the bottom row the
            // terminal scrolls and the cursor stays put.
            let max_y = self
                .known_size()
                .map(|size| size.height.saturating_sub(1))
                .unwrap_or(u16::MAX);
            self.cursor = Some(Position {
                x: pos.x,
                y: pos.y.saturating_add(n).min(max_y),
            });
        }
        Ok(())
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        Backend::hide_cursor(&mut self.inner)
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        Backend::show_cursor(&mut self.inner)
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        match self.cursor {
            Some(pos) => Ok(pos),
            None => self.anchor_at_top(),
        }
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        let pos = position.into();
        Backend::set_cursor_position(&mut self.inner, pos)?;
        self.cursor = Some(pos);
        Ok(())
    }

    fn clear(&mut self) -> io::Result<()> {
        Backend::clear(&mut self.inner)
    }

    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        Backend::clear_region(&mut self.inner, clear_type)
    }

    fn size(&self) -> io::Result<Size> {
        match self.size_override {
            Some(size) => Ok(size),
            None => Backend::size(&self.inner),
        }
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        Backend::window_size(&mut self.inner)
    }

    fn flush(&mut self) -> io::Result<()> {
        Write::flush(&mut self.inner)
    }
}

/// Real inline terminal on top of crossterm + Ratatui.
///
/// Committed history starts at the top of the screen and the live
/// viewport follows it immediately; unused rows stay below the frame.
/// Live redraws and history appends are positioned relative to the
/// tracked cursor so native resize/reflow behavior is preserved. The
/// resize model and scrollback fallback adapt openai/codex at
/// 16dc7ef1e1e334790a685683969d64c4190d66e7
/// (`codex-rs/tui/src/insert_history.rs`,
/// `codex-rs/tui/src/tui/scrollback.rs`).
const COMMITTED_WIDTH_LIMIT: usize = u16::MAX as usize;

pub struct RatatuiSink<W: Write> {
    backend: TrackedBackend<W>,
    live_lines: Vec<StyledLine>,
    pending_commits: Vec<StyledLine>,
    /// Replacement requested while another program owns the terminal.
    /// Applied once, after resume. Commits queued before the replacement
    /// are discarded rather than appended beside it.
    pending_replacement: Option<Vec<StyledLine>>,
    palette: Box<dyn Palette + Send + Sync>,
    explicit_palette: bool,
    /// Another program owns the terminal, so nothing may be written.
    suspended: bool,
    /// Modes were restored (by `finish`, an error path, or `Drop`); later
    /// restores write nothing.
    restored: bool,
    /// Input modes this sink hands over with the terminal. Fixtures that
    /// only render have none.
    modes: Option<TerminalModes>,
    /// Reports the program's status, where the terminal takes reports.
    status: Option<StatusWriter>,
    prev_live: Option<LiveFrame>,
    /// The live frame has reached the bottom of the screen (the transcript
    /// fills the screen). A replay must not move the composer back up after
    /// that, even if the rebuilt transcript or a transient frame is short.
    filled_screen: bool,
    pointer_capture: bool,
    screen: Size,
    viewport: Rect,
    last_live: Option<(u16, usize, usize)>,
    /// The images the terminal has since the screen was last cleared.
    sent_images: HashSet<u32>,
    /// The colours reach the terminal as they are, which images need.
    exact_colors: bool,
    /// Visible committed physical rows on the main screen, above live.
    history_rows: u16,
    /// Occupied cell width of each committed logical row, used to model
    /// the terminal's native reflow footprint across resizes.
    committed_widths: Vec<u16>,
    /// Whether the terminal restores rows pushed into scrollback by a
    /// prior height shrink when the window grows again (tmux does;
    /// Rex keeps ordinary scrollback and only shifts for cursor
    /// visibility).
    resize_restores_scrollback: bool,
    /// Rows pushed out of the active screen by height shrinks that the
    /// terminal may restore on a subsequent grow.
    pending_resize_push: u16,
    /// Whether replay may purge native scrollback with `CSI 3J`. Unknown ANSI
    /// terminals keep this enabled because silent `CSI 3J` failure cannot be
    /// detected without a query; known non-purging terminals use visible-only
    /// redraw.
    purge_scrollback: bool,
    /// Whether this sink is between `BeginSynchronizedUpdate` and
    /// `EndSynchronizedUpdate`; nested transactions join the outer one.
    sync_active: bool,
    /// A terminal write transaction failed; the terminal state is unknown,
    /// so this sink refuses all further rendering rather than attempting a
    /// potentially destructive recovery.
    failed: bool,
    /// Where the cursor rests between writes.
    cursor: caret::CursorState,
}

impl<W: Write> RatatuiSink<W> {
    /// Use an alternate palette for token resolution (Phase 8B seam).
    pub fn with_palette<P: Palette + Send + Sync + 'static>(mut self, palette: P) -> Self {
        self.palette = Box::new(palette);
        self.explicit_palette = true;
        self
    }

    fn numeric_to_color(color: Color) -> RatColor {
        match color {
            Color::Default => RatColor::Reset,
            // Indices 0..=15 are the terminal's ANSI palette; emit the
            // protocol-level basic colors so named ANSI theme colors are
            // not forced through 256-color index sequences.
            Color::Indexed(index @ 0..=15) => match index {
                0 => RatColor::Black,
                1 => RatColor::Red,
                2 => RatColor::Green,
                3 => RatColor::Yellow,
                4 => RatColor::Blue,
                5 => RatColor::Magenta,
                6 => RatColor::Cyan,
                7 => RatColor::Gray,
                8 => RatColor::DarkGray,
                9 => RatColor::LightRed,
                10 => RatColor::LightGreen,
                11 => RatColor::LightYellow,
                12 => RatColor::LightBlue,
                13 => RatColor::LightMagenta,
                14 => RatColor::LightCyan,
                _ => RatColor::White,
            },
            Color::Indexed(index) => RatColor::Indexed(index),
            Color::Rgb(r, g, b) => RatColor::Rgb(r, g, b),
        }
    }

    fn crossterm_color(color: Color) -> crossterm::style::Color {
        Self::numeric_to_color(color).into_crossterm()
    }

    fn resolved_to_style(style: ResolvedStyle) -> Style {
        let mut modifiers = Modifier::empty();
        if style.attributes.bold {
            modifiers |= Modifier::BOLD;
        }
        if style.attributes.dim {
            modifiers |= Modifier::DIM;
        }
        if style.attributes.italic {
            modifiers |= Modifier::ITALIC;
        }
        if style.attributes.underline {
            modifiers |= Modifier::UNDERLINED;
        }
        if style.attributes.reverse {
            modifiers |= Modifier::REVERSED;
        }
        Style::default()
            .fg(Self::numeric_to_color(style.foreground))
            .bg(Self::numeric_to_color(style.background))
            .add_modifier(modifiers)
    }

    fn default_style(style: ResolvedStyle) -> bool {
        style.foreground == Color::Default
            && style.background == Color::Default
            && !style.attributes.bold
            && !style.attributes.dim
            && !style.attributes.italic
            && !style.attributes.underline
            && !style.attributes.reverse
    }

    pub fn new(writer: W, inline_height: u16) -> io::Result<RatatuiSink<W>> {
        RatatuiSink::new_with_startup_lines(writer, inline_height, &[])
    }

    fn terminal_restores_scrollback() -> bool {
        std::env::var_os("TMUX").is_some()
            || std::env::var("TERM_PROGRAM").is_ok_and(|value| value == "tmux")
    }

    fn terminal_purges_scrollback() -> bool {
        !std::env::var("TERM").is_ok_and(|value| value == "dumb")
    }

    /// Test seam for terminals whose grow restores shrink-pushed rows.
    #[doc(hidden)]
    pub fn with_resize_scrollback_restore(mut self, enabled: bool) -> Self {
        self.resize_restores_scrollback = enabled;
        self
    }

    /// Explicit capability for embedders and tests: redirect replay on
    /// terminals known not to purge scrollback (`CSI 3J` ignored). Disabled
    /// replay clears only the visible screen and writes the newest transcript
    /// rows that fit above the live frame, so old saved rows are neither
    /// purged nor duplicated. Defaults to enabled for unknown ANSI terminals.
    pub fn with_scrollback_purge(mut self, enabled: bool) -> Self {
        self.purge_scrollback = enabled;
        self
    }

    /// Let this sink leave and re-enter the terminal's input modes, which
    /// must already be active.
    pub fn with_terminal_modes(mut self, modes: TerminalModes) -> Self {
        self.modes = Some(modes);
        self
    }

    /// Report the program's status to this terminal. `record` is shared with
    /// whatever else may have to clear it.
    pub(crate) fn with_program_status(mut self, record: StatusRecord) -> Self {
        self.status = Some(StatusWriter::new(record));
        self
    }

    /// [`RatatuiSink::with_program_status`] for a test over an injected writer.
    #[doc(hidden)]
    pub fn reporting_program_status(self) -> Self {
        self.with_program_status(StatusRecord::default())
    }

    /// Build a sink against a fixed terminal size. Used by offline render
    /// fixtures; the writer must implement `Write` (for example a buffer).
    pub fn new_with_size(
        writer: W,
        inline_height: u16,
        width: u16,
        height: u16,
    ) -> io::Result<RatatuiSink<W>> {
        let mut backend = TrackedBackend::new(writer);
        backend.size_override = Some(Size {
            width: width.max(1),
            height: height.max(1),
        });
        RatatuiSink::with_backend(backend, inline_height, &[], false)
    }

    pub fn new_with_startup_lines(
        writer: W,
        inline_height: u16,
        startup_lines: &[String],
    ) -> io::Result<RatatuiSink<W>> {
        let mut sink = RatatuiSink::with_backend(
            TrackedBackend::new(writer),
            inline_height,
            startup_lines,
            Self::terminal_restores_scrollback(),
        )?;
        sink.purge_scrollback = Self::terminal_purges_scrollback();
        Ok(sink)
    }

    fn with_backend(
        mut backend: TrackedBackend<W>,
        _inline_height: u16,
        startup_lines: &[String],
        restore_on_grow: bool,
    ) -> io::Result<RatatuiSink<W>> {
        let known = backend.size()?;
        let screen = Size {
            width: known.width.max(1),
            height: known.height.max(1),
        };
        backend.size_override = Some(screen);
        // Establish the known cursor position without querying the
        // terminal (the first ask clears only the visible screen and
        // homes the cursor).
        backend.get_cursor_position()?;
        let viewport = Rect::new(0, 0, screen.width, 1);
        let mut sink = RatatuiSink {
            backend,
            live_lines: Vec::new(),
            pending_commits: Vec::new(),
            pending_replacement: None,
            palette: Box::new(styled::DefaultPalette),
            explicit_palette: false,
            suspended: false,
            restored: false,
            modes: None,
            status: None,
            prev_live: None,
            filled_screen: false,
            pointer_capture: false,
            screen,
            viewport,
            last_live: None,
            history_rows: 0,
            sent_images: HashSet::new(),
            exact_colors: true,
            committed_widths: Vec::new(),
            resize_restores_scrollback: restore_on_grow,
            pending_resize_push: 0,
            purge_scrollback: true,
            sync_active: false,
            failed: false,
            cursor: caret::CursorState::default(),
        };
        sink.backend.hide_cursor()?;
        if !startup_lines.is_empty() {
            let startup_width = sink.screen.width as usize;
            let wrapped = startup_lines
                .iter()
                .flat_map(|line| {
                    styled::wrap_styled_line(&StyledLine::plain(line.clone()), startup_width)
                })
                .collect::<Vec<_>>();
            sink.commit_lines(&wrapped)?;
        }
        sink.backend.flush()?;
        Ok(sink)
    }

    fn ensure_usable(&self) -> io::Result<()> {
        if self.failed {
            Err(io::Error::other(
                "terminal output sink unusable after terminal write failure",
            ))
        } else {
            Ok(())
        }
    }

    fn mark_failed(&mut self) {
        self.failed = true;
        self.prev_live = None;
        self.pending_commits.clear();
        self.pending_replacement = None;
    }

    /// Bracket terminal output in one synchronized update. Nested calls
    /// execute inside the active transaction without emitting another
    /// Begin/End. The End marker and flush happen even when the operation
    /// fails, and the operation's error wins. Any failed write, End, or
    /// flush closes the sink permanently: a retry could diff against or
    /// clear rows whose physical position is no longer known.
    fn synchronized<T>(
        &mut self,
        operation: impl FnOnce(&mut Self) -> io::Result<T>,
    ) -> io::Result<T> {
        if self.sync_active {
            return operation(self);
        }
        if let Err(error) = queue!(self.backend, BeginSynchronizedUpdate) {
            // A failed Begin may have partially reached the terminal. Close
            // the update best-effort and flush before returning the error.
            let _ = queue!(self.backend, EndSynchronizedUpdate);
            let _ = self.backend.flush();
            self.mark_failed();
            return Err(error);
        }
        self.sync_active = true;
        let result = operation(self);
        self.sync_active = false;
        let end = queue!(self.backend, EndSynchronizedUpdate);
        if end.is_err() {
            // Best-effort close so a failed End write does not leave the
            // terminal inside a synchronized update.
            let _ = queue!(self.backend, EndSynchronizedUpdate);
        }
        let flush = self.backend.flush();
        match (result, end, flush) {
            (Err(error), _, _) => {
                self.mark_failed();
                Err(error)
            }
            (Ok(_), Err(error), _) => {
                self.mark_failed();
                Err(error)
            }
            (Ok(_), Ok(()), Err(error)) => {
                self.mark_failed();
                Err(error)
            }
            (Ok(value), Ok(()), Ok(())) => Ok(value),
        }
    }

    /// Effective live viewport height after the last frame.
    pub fn height(&self) -> u16 {
        self.viewport.height
    }

    fn reset_style(&mut self) -> io::Result<()> {
        queue!(
            self.backend,
            SetAttribute(Attribute::Reset),
            SetColors(Colors::new(
                crossterm::style::Color::Reset,
                crossterm::style::Color::Reset
            ))
        )
    }

    fn set_style(&mut self, style: ResolvedStyle) -> io::Result<()> {
        let fg = Self::crossterm_color(style.foreground);
        let bg = Self::crossterm_color(style.background);
        queue!(
            self.backend,
            SetAttribute(Attribute::Reset),
            SetColors(Colors::new(fg, bg))
        )?;
        if style.attributes.bold {
            queue!(self.backend, SetAttribute(Attribute::Bold))?;
        }
        if style.attributes.dim {
            queue!(self.backend, SetAttribute(Attribute::Dim))?;
        }
        if style.attributes.italic {
            queue!(self.backend, SetAttribute(Attribute::Italic))?;
        }
        if style.attributes.underline {
            queue!(self.backend, SetAttribute(Attribute::Underlined))?;
        }
        if style.attributes.reverse {
            queue!(self.backend, SetAttribute(Attribute::Reverse))?;
        }
        Ok(())
    }

    fn render_rows(&self, area: Rect, rows: &[styled::TypedLine]) -> LiveFrame {
        let mut frame = LiveFrame::new(Buffer::empty(area));
        for (row_index, line) in rows.iter().take(area.height as usize).enumerate() {
            let y = area.y + row_index as u16;
            for (column, cell) in line.cells.iter().take(area.width as usize).enumerate() {
                if cell.symbol.is_empty() {
                    // Continuation cell of a wide glyph. The main cell
                    // already covers this column; never print a space
                    // here (that was the wide-glyph corruption).
                    continue;
                }
                let x = area.x + column as u16;
                frame.set_link(x, y, cell.link.as_ref());
                // The columns a wide glyph covers lead where it does.
                for (extra, next) in line.cells.iter().enumerate().skip(column + 1) {
                    if !next.symbol.is_empty() || extra >= area.width as usize {
                        break;
                    }
                    frame.set_link(area.x + extra as u16, y, next.link.as_ref());
                }
                frame.cells.set_stringn(
                    x,
                    y,
                    &cell.symbol,
                    (area.width as usize).saturating_sub(column),
                    Self::resolved_to_style(cell.style),
                );
            }
        }
        frame
    }

    /// Write one laid-out styled row starting at the current cursor
    /// column, clearing the rest of the row first. Wide continuation
    /// cells are skipped so wide glyphs print contiguously.
    fn write_typed_row_here(&mut self, line: &styled::TypedLine) -> io::Result<()> {
        self.write_bytes(b"\r")?;
        self.reset_style()?;
        queue!(self.backend, CtsClear(CtsClearType::CurrentLine))?;
        let last = line
            .cells
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, cell)| {
                if cell.symbol.is_empty() {
                    return None;
                }
                if cell.symbol == " " && Self::default_style(cell.style) {
                    return None;
                }
                Some(index)
            });
        let Some(last) = last else {
            return Ok(());
        };
        let mut current_style: Option<ResolvedStyle> = None;
        let mut open = OpenLink::default();
        for cell in &line.cells[..=last] {
            if cell.symbol.is_empty() {
                continue;
            }
            if current_style != Some(cell.style) {
                self.set_style(cell.style)?;
                current_style = Some(cell.style);
            }
            open.set(&mut self.backend, cell.link.as_ref())?;
            write!(self.backend, "{}", cell.symbol)?;
        }
        // Closed within the row, so a scroll or a clear is outside the link.
        open.set(&mut self.backend, None)
    }

    /// Used display columns of one laid-out committed row. Plain
    /// trailing spaces do not occupy terminal cells, while styled
    /// background cells and wide glyphs do and therefore wrap on a
    /// narrower resize.
    fn typed_row_used_width(line: &styled::TypedLine) -> u16 {
        let mut used = 0u16;
        for (column, cell) in line.cells.iter().enumerate() {
            if cell.symbol.is_empty() {
                continue;
            }
            if cell.symbol == " " && Self::default_style(cell.style) {
                continue;
            }
            let width = styled::display_width(&cell.symbol).max(1);
            used = used.max((column + width).min(u16::MAX as usize) as u16);
        }
        used
    }

    /// Clear the previously painted live frame relative to the cursor.
    /// The cursor sits on the caret, or else on the frame's last physical row
    /// (terminal resize reflow keeps it on the last wrapped row); clearing
    /// upward wipes only live rows and never touches committed history above
    /// them. Leaves the cursor on the top cleared row when `true` is returned.
    fn clear_old_live(&mut self) -> io::Result<bool> {
        let Some(frame) = self.prev_live.take() else {
            return Ok(false);
        };
        let buffer = frame.cells;
        let width = self.screen.width.max(1);
        let heights = Self::live_reflow_heights(&buffer, width);
        let rows = heights
            .iter()
            .sum::<usize>()
            .clamp(1, self.screen.height.max(1) as usize) as u16;
        self.reset_style()?;
        if self.clear_from_caret(&heights, width, rows)? {
            return Ok(true);
        }
        self.write_bytes(b"\r")?;
        queue!(self.backend, CtsClear(CtsClearType::CurrentLine))?;
        for _ in 1..rows {
            self.write_bytes(b"\x1b[1A\r")?;
            queue!(self.backend, CtsClear(CtsClearType::CurrentLine))?;
        }
        Ok(true)
    }

    fn move_cursor_up(&mut self) -> io::Result<()> {
        self.write_bytes(b"\x1b[1A")
    }

    fn write_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.backend.write_all(bytes)
    }

    /// Give the terminal each image that `rows` show and it does not have.
    fn send_images(&mut self, rows: &[styled::TypedLine]) -> io::Result<()> {
        for cell in rows.iter().flat_map(|row| row.cells.iter()) {
            if cell.symbol.starts_with(graphics::PLACEHOLDER)
                && let Color::Rgb(r, g, b) = cell.style.foreground
                && let id = u32::from_be_bytes([0, r, g, b])
                && !self.sent_images.contains(&id)
                && let Some(transfer) = graphics::transfer(id)
            {
                self.write_bytes(&transfer)?;
                self.sent_images.insert(id);
            }
        }
        Ok(())
    }

    fn flush_commits_inner(&mut self) -> io::Result<()> {
        if self.pending_commits.is_empty() {
            return Ok(());
        }
        let lines = std::mem::take(&mut self.pending_commits);
        let width = self.screen.width.max(1);
        let rows = styled::layout_styled_lines(&lines, width as usize, self.palette.as_ref());
        if rows.is_empty() {
            return Ok(());
        }
        self.send_images(&rows)?;
        let had_live = self.clear_old_live()?;
        let screen_height = self.screen.height.max(1);
        if !had_live && self.history_rows > 0 {
            // Cursor is on the last committed row; step onto the next
            // row. At the screen bottom this scrolls the top committed
            // row into native scrollback.
            self.write_bytes(b"\r\n")?;
            if self.history_rows >= screen_height {
                self.history_rows = screen_height - 1;
            }
        }
        for (index, row) in rows.iter().enumerate() {
            if index > 0 {
                self.write_bytes(b"\r\n")?;
            }
            if self.committed_widths.len() < COMMITTED_WIDTH_LIMIT {
                self.committed_widths.push(Self::typed_row_used_width(row));
            }
            self.write_typed_row_here(row)?;
        }
        self.write_bytes(b"\r")?;
        self.reset_style()?;
        let count = rows.len().min(u16::MAX as usize) as u16;
        self.history_rows = self.history_rows.saturating_add(count).min(screen_height);
        let y = self.history_rows.min(screen_height.saturating_sub(1));
        self.viewport = Rect::new(0, y, width, 1);
        Ok(())
    }

    fn draw_live(&mut self) -> io::Result<()> {
        self.synchronized(|sink| sink.draw_live_action(None))
    }

    /// Draw the live frame. With `known_had_live` unset, a matching previous
    /// buffer is updated with Codex-adapted cell/tail diff commands. Callers
    /// that just cleared the old frame pass the clear result so full redraw
    /// geometry remains exact.
    fn draw_live_action(&mut self, known_had_live: Option<bool>) -> io::Result<()> {
        let width = self.screen.width.max(1);
        let screen_height = self.screen.height.max(1);
        if self.live_lines.is_empty() {
            let had_live = match known_had_live {
                Some(had_live) => had_live,
                None => self.clear_old_live()?,
            };
            if had_live && self.history_rows > 0 {
                self.move_cursor_up()?;
            }
            self.prev_live = None;
            let y = self.history_rows.min(screen_height.saturating_sub(1));
            self.viewport = Rect::new(0, y, width, 1);
            self.last_live = Some((y, 0, 0));
            return self.place_cursor(None, 0);
        }

        let (mut planned, start) = self.live_planned();
        self.send_images(&planned)?;
        let desired_height = planned.len().max(1).min(screen_height as usize) as u16;
        let shown = planned.len().min(desired_height as usize);
        let caret = caret::take_caret(&mut planned, shown);
        let target_fits =
            self.history_rows as usize + desired_height as usize <= screen_height as usize;
        if known_had_live.is_none() && target_fits {
            let area = Rect::new(0, self.history_rows, width, desired_height);
            if area.y as usize + area.height as usize >= screen_height as usize {
                self.filled_screen = true;
            }
            if let Some(previous) = self.prev_live.as_ref()
                && previous.cells.area == area
            {
                let mut next = self.render_rows(area, &planned);
                let commands = next.diff_from(previous);
                if commands.is_empty() {
                    self.prev_live = Some(next);
                    self.viewport = area;
                    self.last_live = Some((area.y, start, shown));
                    // The caret can move while no cell changes.
                    return self.place_cursor(caret, desired_height);
                }
                let start_row =
                    previous.cells.area.y + previous.cells.area.height.saturating_sub(1);
                let end_row = area.y + area.height.saturating_sub(1);
                let end_column = planned
                    .get(shown.saturating_sub(1))
                    .map(Self::typed_row_used_width)
                    .unwrap_or(1)
                    .clamp(1, width)
                    - 1;
                self.return_from_caret()?;
                diff::draw_relative(
                    &mut self.backend,
                    commands.into_iter(),
                    |x, y| next.link(x, y),
                    start_row,
                    end_row,
                    end_column,
                )?;
                self.backend.cursor = Some(Position {
                    x: end_column,
                    y: end_row,
                });
                self.prev_live = Some(next);
                self.viewport = area;
                self.last_live = Some((area.y, start, shown));
                return self.place_cursor(caret, desired_height);
            }
        }

        let had_live = match known_had_live {
            Some(had_live) => had_live,
            None => self.clear_old_live()?,
        };
        self.draw_live_full(had_live, &planned, desired_height, shown, start)?;
        self.place_cursor(caret, desired_height)
    }

    fn draw_live_full(
        &mut self,
        had_live: bool,
        planned: &[styled::TypedLine],
        desired_height: u16,
        shown: usize,
        start: usize,
    ) -> io::Result<()> {
        let width = self.screen.width.max(1);
        let screen_height = self.screen.height.max(1);
        if !had_live && self.history_rows > 0 {
            self.write_bytes(b"\r\n")?;
            if self.history_rows >= screen_height {
                self.history_rows = screen_height - 1;
            }
        }
        for (index, row) in planned.iter().take(shown).enumerate() {
            if index > 0 {
                self.write_bytes(b"\r\n")?;
            }
            self.write_typed_row_here(row)?;
        }
        let column = planned
            .get(shown.saturating_sub(1))
            .map(Self::typed_row_used_width)
            .unwrap_or(1)
            .clamp(1, width);
        write!(self.backend, "\x1b[{column}G")?;
        self.reset_style()?;
        self.history_rows = self
            .history_rows
            .min(screen_height.saturating_sub(desired_height));
        let area = Rect::new(0, self.history_rows, width, desired_height);
        let filled = area.y as usize + area.height as usize >= screen_height as usize;
        if filled {
            self.filled_screen = true;
        }
        let next = self.render_rows(area, planned);
        self.prev_live = Some(next);
        self.backend.cursor = Some(Position {
            x: column - 1,
            y: area.y + area.height.saturating_sub(1),
        });
        self.viewport = area;
        self.last_live = Some((area.y, start, shown));
        Ok(())
    }

    fn live_planned(&self) -> (Vec<styled::TypedLine>, usize) {
        let width = self.screen.width.max(1) as usize;
        let screen_height = self.screen.height.max(1) as usize;
        let total = self.live_lines.len();
        let shown = total.min(screen_height);
        let start = total - shown;
        (
            styled::layout_styled_lines(&self.live_lines[start..], width, self.palette.as_ref()),
            start,
        )
    }

    fn visible_replay_capacity(&self) -> usize {
        let height = self.screen.height.max(1) as usize;
        if self.live_lines.is_empty() {
            return height;
        }
        let (live, _) = self.live_planned();
        height.saturating_sub(live.len().max(1).min(height))
    }

    fn live_reflow_heights(buffer: &Buffer, new_width: u16) -> Vec<usize> {
        let width = new_width.max(1) as usize;
        let height = buffer.area.height as usize;
        let mut rows = Vec::with_capacity(height);
        for y in 0..height {
            let mut used = 0usize;
            for x in 0..buffer.area.width {
                let Some(cell) =
                    buffer.cell(Position::new(buffer.area.x + x, buffer.area.y + y as u16))
                else {
                    continue;
                };
                let symbol = cell.symbol();
                if symbol.is_empty() {
                    continue;
                }
                let style = cell.style();
                let plain_space = symbol == " "
                    && style.fg == Some(RatColor::Reset)
                    && style.bg == Some(RatColor::Reset)
                    && style.add_modifier.is_empty();
                if plain_space {
                    continue;
                }
                let cell_width = styled::display_width(symbol).max(1);
                used = used.max(x as usize + cell_width);
            }
            rows.push(if used == 0 { 1 } else { used.div_ceil(width) });
        }
        rows
    }

    #[cfg(test)]
    fn live_reflow_height(buffer: &Buffer, new_width: u16) -> usize {
        Self::live_reflow_heights(buffer, new_width)
            .into_iter()
            .sum()
    }

    fn total_committed_rows(&self, width: u16) -> usize {
        if self.committed_widths.len() >= COMMITTED_WIDTH_LIMIT {
            return COMMITTED_WIDTH_LIMIT;
        }
        let width = width.max(1) as usize;
        let mut total = 0usize;
        for &used in &self.committed_widths {
            let height = if used == 0 {
                1
            } else {
                (used as usize).div_ceil(width).max(1)
            };
            total = total.saturating_add(height);
            if total >= COMMITTED_WIDTH_LIMIT {
                return COMMITTED_WIDTH_LIMIT;
            }
        }
        total
    }

    /// Update the top-anchored history model after a native resize.
    ///
    /// Native width changes reflow committed and live rows. Height shrink
    /// keeps the hidden cursor visible: only rows above the new height are
    /// pushed out, not the full height delta. On grow Rex leaves scrollback
    /// alone, while tmux restores rows pushed by prior shrinks (but not
    /// ordinary scrollback). Live bytes are painted cursor-relatively, so
    /// this model tracks pointer/clearing geometry rather than deciding
    /// where to write absolute rows.
    fn apply_resize_model(&mut self, old_screen: Size, new_size: Size, old_live_rows: usize) {
        let old_width = old_screen.width.max(1);
        let old_height = old_screen.height.max(1) as usize;
        let new_width = new_size.width.max(1);
        let new_height = new_size.height.max(1) as usize;
        let committed = self.total_committed_rows(new_width);
        let active_history = self.history_rows as usize;
        let live = old_live_rows.min(old_height).min(new_height);
        let history_at_width = if new_width != old_width {
            committed.min(old_height.saturating_sub(live))
        } else {
            active_history.min(committed)
        };
        let mut history = history_at_width;
        if new_height < old_height {
            let extent = (history_at_width + live).min(old_height);
            let shift = extent.saturating_sub(new_height);
            let pushed = shift.min(history_at_width);
            history = history_at_width.saturating_sub(shift);
            if self.resize_restores_scrollback {
                self.pending_resize_push =
                    (self.pending_resize_push as usize + pushed).min(u16::MAX as usize) as u16;
            }
        } else if new_height > old_height && self.resize_restores_scrollback {
            let delta = new_height - old_height;
            let restore = (self.pending_resize_push as usize).min(delta);
            let cap = new_height.saturating_sub(live);
            history = (history_at_width + restore).min(committed).min(cap);
            let restored = history.saturating_sub(history_at_width);
            self.pending_resize_push = self.pending_resize_push.saturating_sub(restored as u16);
        }
        history = history.min(new_height.saturating_sub(live));
        self.history_rows = history.min(u16::MAX as usize) as u16;
    }

    fn reconcile_main_resize(&mut self, old_screen: Size, new_size: Size) -> io::Result<()> {
        let new_width = new_size.width.max(1);
        let old_live = self
            .prev_live
            .as_ref()
            .map(|frame| {
                Self::live_reflow_heights(&frame.cells, new_width)
                    .into_iter()
                    .sum::<usize>()
            })
            .unwrap_or(0);
        self.apply_resize_model(old_screen, new_size, old_live);
        Ok(())
    }

    /// Replace the inline terminal with complete rows laid out at the
    /// current width. Adapted from openai/codex at
    /// 16dc7ef1e1e334790a685683969d64c4190d66e7
    /// (`codex-rs/tui/src/tui.rs::clear_for_replay` and
    /// `codex-rs/tui/src/custom_terminal.rs::clear_scrollback_and_visible_screen_ansi`).
    /// Mote additionally brackets the clear, prepared replay and live frame in
    /// synchronized output, resets all row/cursor/diff geometry with the same
    /// operation, and discards queued old-width commits. Without scrollback
    /// purge, only the newest rows fitting above the live frame are written.
    fn replay_structured_lines(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        let width = self.screen.width.max(1);
        let rows = styled::layout_styled_lines(lines, width as usize, self.palette.as_ref());
        let skip = if self.purge_scrollback {
            0
        } else {
            rows.len().saturating_sub(self.visible_replay_capacity())
        };
        let rows = &rows[skip..];
        let widths = rows
            .iter()
            .take(COMMITTED_WIDTH_LIMIT)
            .map(Self::typed_row_used_width)
            .collect::<Vec<_>>();
        self.synchronized(|sink| sink.write_prepared_replay(rows, widths))
    }

    /// Blank rows to write above a rebuilt transcript so the live frame
    /// keeps its bottom position when the transcript is shorter than the
    /// screen. A rebuild must never move the composer up once the screen
    /// has filled: rows stay top-anchored only on a transcript that never
    /// reached the bottom (startup and short sessions).
    fn replay_bottom_pad(&self, rows: usize) -> u16 {
        let screen_height = self.screen.height.max(1) as usize;
        if !self.filled_screen || self.live_lines.is_empty() {
            return 0;
        }
        let (planned, _) = self.live_planned();
        let live_height = planned.len().max(1).min(screen_height);
        screen_height
            .saturating_sub(live_height)
            .saturating_sub(rows)
            .min(u16::MAX as usize) as u16
    }

    fn write_prepared_replay(
        &mut self,
        rows: &[styled::TypedLine],
        widths: Vec<u16>,
    ) -> io::Result<()> {
        let pad = self.replay_bottom_pad(rows.len()) as usize;
        self.backend.clear_for_replay(self.purge_scrollback)?;
        // Clearing the screen drops the terminal's images.
        self.sent_images.clear();
        self.send_images(rows)?;
        self.forget_caret();
        // With an empty transcript, the live frame advances past the blank
        // rows itself; with rows, the first row lands on the row below them.
        let blanks = if rows.is_empty() {
            pad.saturating_sub(1)
        } else {
            pad
        };
        for _ in 0..blanks {
            self.write_bytes(b"\r\n")?;
        }
        for (index, row) in rows.iter().enumerate() {
            if index > 0 {
                self.write_bytes(b"\r\n")?;
            }
            self.write_typed_row_here(row)?;
        }
        if !rows.is_empty() {
            self.write_bytes(b"\r")?;
            self.reset_style()?;
        }
        let width = self.screen.width.max(1);
        let screen_height = self.screen.height.max(1);
        let mut committed_widths = Vec::with_capacity(pad + widths.len());
        committed_widths.resize(pad, 0);
        committed_widths.extend(widths);
        self.committed_widths = committed_widths;
        self.history_rows = (pad + rows.len()).min(screen_height as usize) as u16;
        self.pending_resize_push = 0;
        self.prev_live = None;
        self.last_live = None;
        let y = self.history_rows.min(screen_height.saturating_sub(1));
        self.viewport = Rect::new(0, y, width, 1);
        self.draw_live_action(Some(false))
    }

    /// Whether output has to wait for the main screen to come back.
    fn output_deferred(&self) -> bool {
        self.suspended
    }

    /// Leave every terminal mode this sink can own in a usable state after
    /// an exit or write error: main screen, pointer capture off, default
    /// style, visible cursor. Best-effort across independent failures.
    fn restore_terminal_modes(&mut self) -> io::Result<()> {
        if self.restored {
            return Ok(());
        }
        self.restored = true;
        let mut first_error = None;
        if let Err(error) = self.leave_caret() {
            first_error = Some(error);
        }
        // A failed write can leave a link open, which a style reset keeps.
        if self.failed
            && let Err(error) = self.backend.write_all(link::CLOSE)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        // The cursor is back on the last row of the live frame. Move the shell
        // prompt to column 0 of the row below it, once: this runs only on the
        // first restore, so finish, drop and error exits do not repeat it.
        if self.prev_live.is_some()
            && let Err(error) = self.write_bytes(b"\r\n")
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Some(writer) = &mut self.status
            && let Err(error) = writer.clear(&mut self.backend)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        // Mouse, colours, cursor and synchronized update: the shared output
        // restore. Input modes (paste, keyboard, raw) are the guard's.
        let pointer_capture = std::mem::replace(&mut self.pointer_capture, false);
        if let Err(error) =
            crate::terminal::restore_terminal_output(&mut self.backend, pointer_capture)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        self.backend.cursor = None;
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn commit_lines(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.ensure_usable()?;
        if lines.is_empty() {
            return Ok(());
        }
        if self.output_deferred() {
            self.pending_commits.extend(lines.iter().cloned());
            return Ok(());
        }
        self.pending_commits.extend(lines.iter().cloned());
        self.synchronized(|sink| {
            sink.flush_commits_inner()?;
            if !sink.live_lines.is_empty() {
                sink.draw_live_action(None)?;
            }
            Ok(())
        })
    }
}

impl<W: Write + Send> OutputSink for RatatuiSink<W> {
    fn report_status(&mut self, status: ProgramStatus) -> io::Result<()> {
        if self.suspended || self.restored {
            return Ok(());
        }
        self.ensure_usable()?;
        if let Some(writer) = &mut self.status {
            writer.report(&mut self.backend, status)?;
        }
        Ok(())
    }

    fn keep_status(&mut self) {
        if let Some(writer) = &mut self.status {
            writer.keep();
        }
    }

    fn set_palette(&mut self, palette: Box<dyn Palette + Send + Sync>) -> bool {
        if self.explicit_palette {
            return false;
        }
        self.palette = palette;
        true
    }

    fn set_color_capability(
        &mut self,
        capability: crate::terminal::frontend::theme::ColorCapability,
    ) {
        use crate::terminal::frontend::theme::ColorCapability;
        self.backend
            .set_basic_ansi(matches!(capability, ColorCapability::Ansi16));
        self.exact_colors = matches!(
            capability,
            ColorCapability::TrueColor | ColorCapability::Ansi256
        );
    }

    fn image_cell(&self) -> Option<graphics::Cell> {
        let shows = self.exact_colors && graphics::supported(|name| std::env::var(name).ok());
        shows.then(graphics::cell_size)
    }

    fn commit(&mut self, lines: &[String]) -> io::Result<()> {
        self.commit_styled(&styled::from_plain_lines(lines))
    }

    fn commit_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.commit_lines(lines)
    }

    fn commit_styled_with_live(
        &mut self,
        commits: &[Vec<StyledLine>],
        live: &[StyledLine],
    ) -> io::Result<()> {
        self.ensure_usable()?;
        for commit in commits {
            self.pending_commits.extend(commit.iter().cloned());
        }
        self.live_lines = live.to_vec();
        if self.output_deferred() {
            return Ok(());
        }
        self.synchronized(|sink| {
            sink.flush_commits_inner()?;
            sink.draw_live_action(None)
        })
    }

    fn replace_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.ensure_usable()?;
        if self.output_deferred() {
            self.pending_commits.clear();
            self.pending_replacement = Some(lines.to_vec());
            return Ok(());
        }
        self.pending_replacement = None;
        self.pending_commits.clear();
        match self.replay_structured_lines(lines) {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = self.restore_terminal_modes();
                Err(error)
            }
        }
    }

    fn replace_styled_with_live(
        &mut self,
        lines: &[StyledLine],
        live: &[StyledLine],
    ) -> io::Result<()> {
        self.live_lines = live.to_vec();
        self.replace_styled(lines)
    }

    fn live(&mut self, lines: &[String]) -> io::Result<()> {
        self.live_styled(&styled::from_plain_lines(lines))
    }

    fn live_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.ensure_usable()?;
        if self.live_lines == lines && self.last_live.is_some() {
            return Ok(());
        }
        self.live_lines = lines.to_vec();
        if self.output_deferred() {
            return Ok(());
        }
        self.draw_live()
    }

    fn last_live_area(&self) -> Option<(u16, usize, usize)> {
        self.last_live
    }

    fn set_pointer_capture(&mut self, enabled: bool) -> io::Result<()> {
        self.ensure_usable()?;
        if self.pointer_capture == enabled {
            return Ok(());
        }
        self.pointer_capture = enabled;
        if self.suspended {
            return Ok(());
        }
        if enabled {
            queue!(self.backend, crossterm::event::EnableMouseCapture)?;
        } else {
            queue!(self.backend, crossterm::event::DisableMouseCapture)?;
        }
        Ok(())
    }

    fn resize(&mut self, width: u16, height: u16) -> io::Result<()> {
        self.ensure_usable()?;
        let width = width.max(1);
        let height = height.max(1);
        let new_size = Size { width, height };
        if new_size == self.screen {
            return Ok(());
        }
        self.synchronized(|sink| {
            let old_screen = sink.screen;
            sink.reconcile_main_resize(old_screen, new_size)?;
            sink.screen = new_size;
            sink.backend.size_override = Some(new_size);
            let had_live = sink.clear_old_live()?;
            sink.filled_screen = false;
            sink.draw_live_action(Some(had_live))
        })
    }

    fn suspend(&mut self) -> io::Result<()> {
        self.ensure_usable()?;
        if self.output_deferred() {
            return Err(io::Error::other("the main screen is not active"));
        }
        self.synchronized(|sink| {
            // Leave the cursor on an empty row below the committed ones: a
            // program that prints there must not overwrite history.
            if !sink.clear_old_live()? && sink.history_rows > 0 {
                sink.write_bytes(b"\r\n")?;
                sink.history_rows = sink.history_rows.min(sink.screen.height.max(1) - 1);
            }
            sink.last_live = None;
            sink.filled_screen = false;
            sink.live_lines.clear();
            Ok(())
        })?;
        self.suspended = true;
        // The program that takes over reports for itself. A record that cannot
        // be cleared now is left to the mode guard.
        if let Some(writer) = &mut self.status {
            let _ = writer.clear(&mut self.backend);
        }
        if self.pointer_capture {
            queue!(self.backend, crossterm::event::DisableMouseCapture)?;
        }
        self.reset_style()?;
        self.show_cursor_for_another_program()?;
        match self.modes.as_mut() {
            Some(modes) => modes.leave(&mut self.backend),
            None => self.backend.flush(),
        }
    }

    fn resume(&mut self) -> io::Result<Option<(u16, u16)>> {
        self.ensure_usable()?;
        if !self.suspended {
            return Ok(None);
        }
        let mut size = None;
        if let Some(modes) = self.modes.as_mut() {
            modes.enter(&mut self.backend)?;
            size = modes.size();
        }
        if let Some((width, height)) = size {
            let old = self.screen;
            let new = Size {
                width: width.max(1),
                height: height.max(1),
            };
            if new != old {
                // One row below history: the empty one `suspend` left.
                self.apply_resize_model(old, new, 1);
                self.screen = new;
                self.backend.size_override = Some(new);
            }
        }
        if self.pointer_capture {
            queue!(self.backend, crossterm::event::EnableMouseCapture)?;
        }
        self.suspended = false;
        // Frames kept meanwhile may be laid out for another width.
        self.live_lines.clear();
        self.synchronized(|sink| {
            sink.reset_style()?;
            sink.hide_cursor_again()?;
            // Return to the last committed row, where commits and live
            // frames start. The cursor is on the row `suspend` left, or
            // below whatever the program printed there.
            sink.write_bytes(b"\r\x1b[J")?;
            if sink.history_rows > 0 {
                sink.move_cursor_up()?;
            }
            if let Some(mut rows) = sink.pending_replacement.take() {
                rows.append(&mut sink.pending_commits);
                sink.replay_structured_lines(&rows)
            } else {
                sink.flush_commits_inner()
            }
        })?;
        Ok(size)
    }

    fn finish(&mut self) -> io::Result<()> {
        let mut first_error = None;
        if let Err(error) = self.restore_terminal_modes()
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

impl<W: Write> Drop for RatatuiSink<W> {
    /// Runs on error `?`, unwind, or a caller that drops the sink without
    /// `finish`. Restores once; a suspended sink has already left the modes
    /// and is restored by the guard. The restore is idempotent.
    fn drop(&mut self) {
        if !self.suspended {
            let _ = self.restore_terminal_modes();
        }
    }
}

#[cfg(test)]
#[path = "../../tests/support/color.rs"]
mod color;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::frontend::clock::ManualClock;

    #[test]
    fn replacement_is_traced_separately_and_folds_into_transcript() {
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
        let mut sink = CaptureSink::new(clock);
        let old_one = styled::from_plain_lines(&["old one".to_string()]);
        let old_two = styled::from_plain_lines(&["old two".to_string()]);
        let replacement = styled::from_plain_lines(&["new one".to_string()]);
        let new_two = styled::from_plain_lines(&["new two".to_string()]);
        sink.commit_styled(&old_one).unwrap();
        sink.commit_styled(&old_two).unwrap();
        sink.replace_styled(&replacement).unwrap();
        sink.commit_styled(&new_two).unwrap();
        assert_eq!(sink.committed(), ["old one", "old two", "new two"]);
        assert_eq!(sink.committed_writes(), 3);
        assert_eq!(sink.replaced_writes(), 1);
        assert_eq!(sink.styled_replaced(), replacement);
        assert_eq!(sink.transcript(), ["new one", "new two"]);
        assert_eq!(
            sink.styled_transcript(),
            [replacement[0].clone(), new_two[0].clone()]
        );
    }

    #[test]
    fn default_replacement_keeps_custom_sink_output_intact() {
        struct LegacySink {
            committed: Vec<String>,
        }
        impl OutputSink for LegacySink {
            fn commit(&mut self, lines: &[String]) -> io::Result<()> {
                self.committed.extend_from_slice(lines);
                Ok(())
            }
            fn live(&mut self, _lines: &[String]) -> io::Result<()> {
                Ok(())
            }
            fn resize(&mut self, _width: u16, _height: u16) -> io::Result<()> {
                Ok(())
            }
        }
        let mut sink = LegacySink {
            committed: vec!["old".to_string()],
        };
        sink.replace_styled(&styled::from_plain_lines(&["rebuilt".to_string()]))
            .unwrap();
        assert_eq!(sink.committed, ["old"]);
    }

    #[test]
    fn live_height_follows_actual_frame_rows() {
        let (backend, _written) = tracked_backend();
        let mut sink = RatatuiSink::with_backend(backend, 23, &[], false).unwrap();
        sink.live(&["one".to_string(), "two".to_string()]).unwrap();
        assert_eq!(sink.height(), 2);
        assert_eq!(sink.last_live_area(), Some((0, 0, 2)));
        sink.live(&["only".to_string()]).unwrap();
        assert_eq!(sink.height(), 1);
        assert_eq!(sink.last_live_area(), Some((0, 0, 1)));
    }

    #[test]
    fn live_reflow_height_reads_styled_buffer_at_screen_offsets() {
        let mut buffer = Buffer::empty(Rect::new(0, 20, 80, 3));
        buffer.set_stringn(
            0,
            20,
            "─".repeat(80),
            80,
            Style::default().fg(RatColor::Blue),
        );
        buffer.set_stringn(
            0,
            21,
            " ".repeat(80),
            80,
            Style::default().bg(RatColor::Red),
        );
        buffer.set_stringn(
            0,
            22,
            " ".repeat(80),
            80,
            Style::default().fg(RatColor::Reset).bg(RatColor::Reset),
        );
        // Border and styled background spaces occupy 80 columns and wrap to
        // two rows at width 50; plain trailing spaces do not reflow.
        assert_eq!(
            RatatuiSink::<SharedWriter>::live_reflow_height(&buffer, 50),
            5
        );
    }

    #[derive(Clone, Default)]
    struct SharedWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn tracked_backend() -> (TrackedBackend<SharedWriter>, SharedWriter) {
        let written = SharedWriter::default();
        let mut backend = TrackedBackend::new(written.clone());
        backend.size_override = Some(Size {
            width: 80,
            height: 24,
        });
        (backend, written)
    }

    fn written_bytes(written: &SharedWriter) -> Vec<u8> {
        written.0.lock().unwrap().clone()
    }

    #[test]
    fn first_cursor_ask_clears_visible_screen_and_homes_without_querying() {
        // No ESC[6n is ever sent: a terminal that never answers it
        // (Rex) must not stall or fail startup. The wrapper instead
        // clears only the visible screen and homes the cursor to a
        // known top-left position (scrollback preserved, never
        // purged), reports it once, then answers from tracked state.
        let (mut backend, written) = tracked_backend();
        let started = Instant::now();
        let pos = backend.get_cursor_position().unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "first cursor ask must be effectively instant"
        );
        assert_eq!(pos, Position { x: 0, y: 0 });
        let bytes = written_bytes(&written);
        assert!(
            bytes.windows(4).any(|w| w == b"\x1b[2J"),
            "visible screen is cleared (ESC[2J)"
        );
        assert!(
            bytes.windows(6).any(|w| w == b"\x1b[1;1H"),
            "cursor is homed to the top-left"
        );
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[3J"),
            "scrollback must never be purged (no ESC[3J)"
        );
        assert!(
            !bytes.starts_with(&b"\r\n".repeat(24)),
            "no screenful of blank scroll is emitted"
        );
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[6n"),
            "terminal must never be queried for its cursor position"
        );
        assert_eq!(backend.get_cursor_position().unwrap(), pos);
        assert_eq!(
            written_bytes(&written),
            bytes,
            "later asks write nothing and re-anchor nothing"
        );
    }

    #[test]
    fn no_cursor_query_is_ever_sent() {
        // Every backend operation Ratatui performs (including the
        // ones behind clear/resize) must reuse tracked state; the
        // bytes on the wire contain the anchor and draw commands
        // but never a device-status-report query.
        let (mut backend, written) = tracked_backend();
        backend.get_cursor_position().unwrap();
        backend
            .set_cursor_position(Position { x: 3, y: 5 })
            .unwrap();
        backend.append_lines(2).unwrap();
        backend.clear().unwrap();
        backend.clear_region(ClearType::All).unwrap();
        let bytes = written_bytes(&written);
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[6n"),
            "no ESC[6n cursor query may be sent"
        );
        assert_eq!(
            backend.get_cursor_position().unwrap(),
            Position { x: 3, y: 7 }
        );
    }

    #[test]
    fn tracked_cursor_follows_moves_draws_and_appends() {
        let (mut backend, _) = tracked_backend();
        // First ask anchors at the top row after clear+home.
        assert_eq!(backend.get_cursor_position().unwrap().y, 0);
        backend
            .set_cursor_position(Position { x: 2, y: 7 })
            .unwrap();
        assert_eq!(
            backend.get_cursor_position().unwrap(),
            Position { x: 2, y: 7 }
        );
        backend.append_lines(3).unwrap();
        assert_eq!(
            backend.get_cursor_position().unwrap(),
            Position { x: 2, y: 10 }
        );
        // At the bottom row further LFs scroll; the row stays.
        backend.append_lines(100).unwrap();
        assert_eq!(
            backend.get_cursor_position().unwrap(),
            Position { x: 2, y: 23 }
        );
        let mut cell = Cell::default();
        cell.set_symbol("x");
        backend.draw(std::iter::once((5, 6, &cell))).unwrap();
        assert_eq!(
            backend.get_cursor_position().unwrap(),
            Position { x: 6, y: 6 }
        );
        backend.draw(std::iter::once((79, 6, &cell))).unwrap();
        assert_eq!(
            backend.get_cursor_position().unwrap(),
            Position { x: 79, y: 6 }
        );
    }

    #[test]
    fn an_image_is_sent_once_before_its_rows_and_again_after_a_rebuild() {
        if !color::runs_with_color(
            module_path!(),
            "an_image_is_sent_once_before_its_rows_and_again_after_a_rebuild",
        ) {
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("dot.png");
        image::RgbImage::from_pixel(16, 16, image::Rgb([0, 0, 255]))
            .save(&path)
            .unwrap();
        let placed = graphics::place(&path, graphics::Cell::default(), 10, 10).unwrap();
        let row = StyledLine::new(vec![styled::Span::new(
            placed.row(0),
            styled::Token::new(placed.token()),
        )]);
        let (r, g, b) = graphics::color_of(&placed.token()).unwrap();
        // The colour that names the image, as the terminal is told it.
        let colored = format!("38;2;{r};{g};{b}");

        let (backend, written) = tracked_backend();
        let mut sink = RatatuiSink::with_backend(backend, 2, &[], false).unwrap();
        let sent = |written: &_| {
            let bytes = written_bytes(written);
            let text = String::from_utf8_lossy(&bytes);
            let count = text.matches("\x1b_Ga=T,U=1").count();
            (count, text.into_owned())
        };
        sink.commit_styled(std::slice::from_ref(&row)).unwrap();
        sink.commit_styled(std::slice::from_ref(&row)).unwrap();
        sink.live_styled(std::slice::from_ref(&row)).unwrap();
        let (count, text) = sent(&written);
        assert_eq!(count, 1);
        assert!(text.contains(&colored), "{text:?}");
        assert!(text.find("\x1b_Ga=T").unwrap() < text.find(graphics::PLACEHOLDER).unwrap());

        sink.replace_styled(std::slice::from_ref(&row)).unwrap();
        assert_eq!(sent(&written).0, 2);
    }

    #[test]
    fn images_that_want_one_number_are_both_sent_and_both_again_after_a_rebuild() {
        if !color::runs_with_color(
            module_path!(),
            "images_that_want_one_number_are_both_sent_and_both_again_after_a_rebuild",
        ) {
            return;
        }
        let mut digest = [0x5a; 32];
        let first = graphics::placed_with_digest(digest, b"first picture");
        digest[31] = 0;
        let second = graphics::placed_with_digest(digest, b"second picture");
        assert_ne!(first.token(), second.token());
        let rows = [&first, &second].map(|placed| {
            StyledLine::new(vec![styled::Span::new(
                placed.row(0),
                styled::Token::new(placed.token()),
            )])
        });

        let (backend, written) = tracked_backend();
        let mut sink = RatatuiSink::with_backend(backend, 2, &[], false).unwrap();
        // How often each picture was sent, by its bytes as the terminal gets them.
        let sent = || {
            let bytes = written_bytes(&written);
            let text = String::from_utf8_lossy(&bytes).into_owned();
            ["Zmlyc3QgcGljdHVyZQ==", "c2Vjb25kIHBpY3R1cmU="]
                .map(|picture| text.matches(picture).count())
        };
        sink.commit_styled(&rows).unwrap();
        sink.commit_styled(&rows).unwrap();
        assert_eq!(sent(), [1, 1]);

        sink.replace_styled(&rows).unwrap();
        assert_eq!(sent(), [2, 2]);
    }

    #[test]
    fn sink_starts_and_resizes_without_any_cursor_query() {
        // Regression: RatatuiSink::new propagated the inline
        // viewport's ESC[6n timeout (two seconds, then fatal) for
        // terminals that never answer it. Construction must now be
        // pure local work plus the clear+home anchor.
        let (backend, written) = tracked_backend();
        let started = Instant::now();
        let mut sink = RatatuiSink::with_backend(backend, 2, &[], false).unwrap();
        sink.live(&["> ".to_string()]).unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "sink construction must be effectively instant"
        );
        // Bottom-docked one-row live viewport in a 24-row terminal.
        assert_eq!(sink.last_live_area(), Some((0, 0, 1)));
        let bytes = written_bytes(&written);
        assert!(
            bytes.windows(4).any(|w| w == b"\x1b[2J"),
            "anchor cleared the visible screen first"
        );
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[3J"),
            "scrollback must never be purged (no ESC[3J)"
        );
        assert!(
            !bytes.starts_with(&b"\r\n".repeat(24)),
            "no screenful of blank scroll is emitted"
        );
        let bytes = written_bytes(&written);
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[6n"),
            "no ESC[6n cursor query may be sent"
        );
        // A later resize (and the clear it arms) must reuse tracked
        // state, not query the terminal again.
        sink.backend.size_override = Some(Size {
            width: 80,
            height: 10,
        });
        sink.resize(80, 10).unwrap();
        sink.live(&["> hi".to_string()]).unwrap();
        let bytes = written_bytes(&written);
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[6n"),
            "resize/clear must not query the cursor either"
        );
    }

    #[test]
    fn startup_lines_are_committed_after_the_clear_anchor() {
        // Lines printed before the terminal took over would be
        // erased by the clear+home anchor; handed to the sink as
        // startup lines they are committed afterwards, so they
        // land in scrollback above the live prompt.
        let (backend, written) = tracked_backend();
        let startup = [
            "mote: no model is connected".to_string(),
            "mote: session s1 (resume with --session s1)".to_string(),
        ];
        let mut sink = RatatuiSink::with_backend(backend, 2, &startup, false).unwrap();
        sink.live(&["> ".to_string()]).unwrap();
        let bytes = written_bytes(&written);
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            bytes.windows(4).any(|w| w == b"\x1b[2J"),
            "visible screen was cleared first"
        );
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[3J"),
            "scrollback must never be purged (no ESC[3J)"
        );
        assert!(
            text.contains("no model is connected"),
            "provider line survives startup: {text:?}"
        );
        assert!(
            text.contains("session s1"),
            "session line survives startup: {text:?}"
        );
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[6n"),
            "no ESC[6n cursor query may be sent"
        );
    }

    fn strip_terminal_escapes(bytes: &[u8]) -> String {
        let mut text = String::new();
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == 0x1b {
                index += 1;
                if index < bytes.len() && bytes[index] == b'[' {
                    index += 1;
                    while index < bytes.len() {
                        let byte = bytes[index];
                        index += 1;
                        if (0x40..=0x7e).contains(&byte) {
                            break;
                        }
                    }
                } else if index < bytes.len() {
                    index += 1;
                }
            } else {
                text.push(bytes[index] as char);
                index += 1;
            }
        }
        text
    }

    #[test]
    fn narrow_startup_wraps_full_rows_at_terminal_width_and_keeps_boundaries() {
        let (mut backend, written) = tracked_backend();
        backend.size_override = Some(Size {
            width: 24,
            height: 24,
        });
        let startup = [
            "mote: no model is connected - type /login to connect one, or pass --connection"
                .to_string(),
            "mote: diagnostic: bundled.context: context store failed".to_string(),
        ];
        let mut sink = RatatuiSink::with_backend(backend, 2, &startup, false).unwrap();
        sink.live(&["> ".to_string()]).unwrap();
        let bytes = written_bytes(&written);
        let clear_at = bytes
            .windows(4)
            .position(|window| window == b"\x1b[2J")
            .expect("startup clear anchor");
        let text = strip_terminal_escapes(&bytes[clear_at..]);
        let compact: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
        for expected in &startup {
            let expected: String = expected.chars().filter(|ch| !ch.is_whitespace()).collect();
            assert!(
                compact.contains(&expected),
                "wrapped startup kept complete row: {expected:?}; rendered {text:?}"
            );
        }
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[6n"),
            "wrapping must not query the cursor"
        );
        // Wrapping each row independently preserves row boundaries. A trailing
        // breakable space may hang one cell past the width in the wrapped model;
        // layout clips it at the terminal width.
        let palette = styled::DefaultPalette;
        let wrapped = startup
            .iter()
            .flat_map(|line| styled::wrap_styled_line(&StyledLine::plain(line.clone()), 24))
            .collect::<Vec<_>>();
        assert!(wrapped.len() > startup.len());
        assert!(
            wrapped
                .iter()
                .any(|line| line.plain_text().contains("connect"))
        );
        assert!(
            wrapped
                .iter()
                .any(|line| line.plain_text().contains("bundled.context"))
        );
        for line in &wrapped {
            let laid_out = styled::layout_styled_line(line, 24, &palette);
            let visible: usize = laid_out
                .cells
                .iter()
                .map(|cell| styled::display_width(&cell.symbol))
                .sum();
            assert!(visible <= 24, "rendered cells fit terminal width");
        }
    }

    #[test]
    fn resize_after_wrapped_startup_preserves_startup_above_first_live_draw() {
        let (mut backend, written) = tracked_backend();
        backend.size_override = Some(Size {
            width: 80,
            height: 24,
        });
        let startup = [
            "mote: no model is connected - type /login to connect one, or pass --connection"
                .to_string(),
            "mote: session 0123456789abcdef0123456789abcdef0123 (resume with --session 0123456789abcdef0123456789abcdef0123)".to_string(),
        ];
        let mut sink = RatatuiSink::with_backend(backend, 23, &startup, false).unwrap();
        let first = styled::from_plain_lines(&[
            "older live".to_string(),
            "› ▌ Write a message…".to_string(),
            "~/proj · main".to_string(),
        ]);
        sink.live_styled(&first).unwrap();
        let resize_at = written_bytes(&written).len();
        sink.backend.size_override = Some(Size {
            width: 117,
            height: 60,
        });
        sink.resize(117, 60).unwrap();
        let second = styled::from_plain_lines(&[
            "› ▌ Write a message…".to_string(),
            "~/proj · main".to_string(),
        ]);
        sink.live_styled(&second).unwrap();
        let bytes = written_bytes(&written);
        let after_resize = &bytes[resize_at..];
        let text = String::from_utf8_lossy(after_resize);
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[3J"),
            "startup scrollback is never purged"
        );
        assert!(
            !text.contains("\u{1b}[2J"),
            "resize must not clear the visible screen"
        );
        assert!(
            text.contains("\u{1b}[2K\u{1b}[1A\r\u{1b}[2K\u{1b}[1A\r\u{1b}[2K"),
            "resize clears the old live rows cursor-relatively: {text:?}"
        );
        assert!(
            !text.contains(";1H"),
            "resize must not address committed or live rows by absolute row: {text:?}"
        );
        assert!(
            !text.contains("\u{1b}[6n"),
            "resize must not query the cursor"
        );
        let startup_bytes = strip_terminal_escapes(&bytes[..resize_at]);
        for line in &startup {
            let compact: String = line.chars().filter(|ch| !ch.is_whitespace()).collect();
            let emitted: String = startup_bytes
                .chars()
                .filter(|ch| !ch.is_whitespace())
                .collect();
            assert!(
                emitted.contains(&compact),
                "startup row stays in native scrollback: {line:?}"
            );
        }
        assert_eq!(sink.height(), 2);
    }
}
