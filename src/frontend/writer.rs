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
//! once; the viewer uses the full alternate screen. Commits issued
//! while the viewer is open are buffered and flushed, in order, on
//! return.
//!
//! Live-frame replacement is cursor-relative so native resize reflow
//! and scrollback restoration are respected without rewriting
//! committed rows. The viewport and history-insertion approach adapt
//! openai/codex at 16dc7ef1e1e334790a685683969d64c4190d66e7
//! (`codex-rs/tui/src/insert_history.rs` and
//! `codex-rs/tui/src/tui/scrollback.rs`). Full-screen live frames clear
//! before scrolling so stale rows never enter scrollback.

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
use crate::terminal::frontend::styled::{
    self, Color, Palette, ResolvedStyle, StyledLine, sanitize_styled_lines,
};

mod diff;

#[derive(Clone, Debug, PartialEq)]
pub enum WriteKind {
    /// Lines appended to native scrollback.
    Committed,
    /// Complete retained transcript rows supplied to the replacement
    /// operation. Never counted as an ordinary commit.
    Replaced,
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
    fn viewer_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.viewer(&styled::to_plain_lines(lines))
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
}

impl CaptureSink {
    pub fn new(clock: Arc<dyn Clock>) -> CaptureSink {
        CaptureSink {
            trace: Arc::new(Mutex::new(Vec::new())),
            typed: Arc::new(Mutex::new(Vec::new())),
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

    pub fn styled_committed(&self) -> Vec<StyledLine> {
        self.typed_trace()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .flat_map(|entry| entry.lines.clone())
            .collect()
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

    pub fn styled_viewer(&self) -> Vec<StyledLine> {
        self.typed_trace()
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Viewer)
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
    /// replacements in write order. Live/viewer writes do not alter it.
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
        let lines: Vec<String> = lines
            .iter()
            .map(|line| styled::sanitize_text(line))
            .collect();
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

    fn enter_viewer(&mut self) -> io::Result<()> {
        self.record_styled(WriteKind::EnterViewer, &[]);
        Ok(())
    }

    fn viewer(&mut self, lines: &[String]) -> io::Result<()> {
        self.viewer_styled(&styled::from_plain_lines(lines))
    }

    fn viewer_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.record_styled(WriteKind::Viewer, lines);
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
                if part == "38" || part == "48" {
                    if parts.peek() == Some(&"5") {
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
                }
                converted.push(part.to_string());
            }
            out.extend_from_slice(b"\x1b[");
            if changed {
                let params = converted.join(";");
                out.extend_from_slice(&params.as_bytes());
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
/// and alternate-screen entry/exit (which save and restore the
/// cursor in the terminal) save and restore it here.

pub struct TrackedBackend<W: Write> {
    inner: CrosstermBackend<BasicAnsiWriter<W>>,
    basic_ansi: Arc<std::sync::atomic::AtomicBool>,
    /// Last known cursor position, established by the first
    /// clear+home anchor and updated by every move.
    cursor: Option<Position>,
    /// `Some(saved)` while on the alternate screen, where `saved`
    /// is the main-screen cursor the terminal will restore on exit
    /// (`None` inside means it was unknown when entering).
    alternate_saved: Option<Option<Position>>,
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
            alternate_saved: None,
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

    /// Enter the alternate screen, remembering the main-screen
    /// cursor the terminal saves and restores around it.
    pub fn enter_alternate_screen(&mut self) -> io::Result<()> {
        queue!(self.inner, crossterm::terminal::EnterAlternateScreen)?;
        self.alternate_saved = Some(self.cursor.take());
        self.cursor = Some(Position { x: 0, y: 0 });
        Ok(())
    }

    /// Leave the alternate screen, restoring the tracked
    /// main-screen cursor.
    pub fn leave_alternate_screen(&mut self) -> io::Result<()> {
        queue!(self.inner, crossterm::terminal::LeaveAlternateScreen)?;
        self.cursor = self.alternate_saved.take().unwrap_or(None);
        Ok(())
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
/// `codex-rs/tui/src/tui/scrollback.rs`). The viewer uses the full
/// alternate screen independently of the inline live frame.
const COMMITTED_WIDTH_LIMIT: usize = u16::MAX as usize;

pub struct RatatuiSink<W: Write> {
    backend: TrackedBackend<W>,
    live_lines: Vec<StyledLine>,
    pending_commits: Vec<StyledLine>,
    /// Replacement requested while the alternate-screen viewer owns the
    /// terminal. Applied once, after leaving the viewer. Commits queued
    /// before the replacement are discarded rather than appended beside it.
    pending_replacement: Option<Vec<StyledLine>>,
    palette: Box<dyn Palette + Send + Sync>,
    explicit_palette: bool,
    in_viewer: bool,
    viewer_lines: Vec<StyledLine>,
    prev_live: Option<Buffer>,
    prev_viewer: Option<Buffer>,
    pointer_capture: bool,
    screen: Size,
    /// Main-screen dimensions while the alternate viewer is active.
    main_screen: Size,
    viewport: Rect,
    last_live: Option<(u16, usize, usize)>,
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
            in_viewer: false,
            viewer_lines: Vec::new(),
            prev_live: None,
            prev_viewer: None,
            pointer_capture: false,
            screen,
            main_screen: screen,
            viewport,
            last_live: None,
            history_rows: 0,
            committed_widths: Vec::new(),
            resize_restores_scrollback: restore_on_grow,
            pending_resize_push: 0,
            purge_scrollback: true,
            sync_active: false,
            failed: false,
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
        self.prev_viewer = None;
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
        Ok(())
    }

    fn move_to(&mut self, x: u16, y: u16) -> io::Result<()> {
        self.backend.set_cursor_position(Position { x, y })
    }

    fn clear_screen_all(&mut self) -> io::Result<()> {
        self.reset_style()?;
        self.move_to(0, 0)?;
        queue!(self.backend, CtsClear(CtsClearType::All))?;
        self.move_to(0, 0)
    }

    fn render_rows_buffer(&self, area: Rect, rows: &[styled::TypedLine]) -> Buffer {
        let mut buffer = Buffer::empty(area);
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
                buffer.set_stringn(
                    x,
                    y,
                    &cell.symbol,
                    (area.width as usize).saturating_sub(column),
                    Self::resolved_to_style(cell.style),
                );
            }
        }
        buffer
    }

    fn draw_diff(&mut self, previous: Option<&Buffer>, next: &Buffer) -> io::Result<()> {
        let blank;
        let base = match previous {
            Some(previous) if previous.area == next.area => previous,
            _ => {
                blank = Buffer::empty(next.area);
                &blank
            }
        };
        let diffs = base.diff(next);
        if !diffs.is_empty() {
            self.backend.draw(diffs.into_iter())?;
        }
        Ok(())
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
        for cell in &line.cells[..=last] {
            if cell.symbol.is_empty() {
                continue;
            }
            if current_style != Some(cell.style) {
                self.set_style(cell.style)?;
                current_style = Some(cell.style);
            }
            write!(self.backend, "{}", cell.symbol)?;
        }
        Ok(())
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
    /// The cursor sits on the frame's last physical row (terminal resize
    /// reflow keeps it on the last wrapped row); clearing upward wipes
    /// only live rows and never touches committed history above them.
    /// Leaves the cursor on the top cleared row when `true` is returned.
    fn clear_old_live(&mut self) -> io::Result<bool> {
        let Some(buffer) = self.prev_live.take() else {
            return Ok(false);
        };
        let rows = Self::live_reflow_heights(&buffer, self.screen.width.max(1))
            .into_iter()
            .sum::<usize>()
            .clamp(1, self.screen.height.max(1) as usize) as u16;
        self.reset_style()?;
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
            return self.backend.hide_cursor();
        }

        let (planned, start) = self.live_planned();
        let desired_height = planned.len().max(1).min(screen_height as usize) as u16;
        let shown = planned.len().min(desired_height as usize);
        let target_fits =
            self.history_rows as usize + desired_height as usize <= screen_height as usize;
        if known_had_live.is_none() && target_fits {
            let area = Rect::new(0, self.history_rows, width, desired_height);
            if let Some(previous) = self.prev_live.as_ref() {
                if previous.area == area {
                    let next = self.render_rows_buffer(area, &planned);
                    let commands = diff::diff_buffers(previous, &next);
                    if commands.is_empty() {
                        self.prev_live = Some(next);
                        self.viewport = area;
                        self.last_live = Some((area.y, start, shown));
                        return Ok(());
                    }
                    let start_row = previous.area.y + previous.area.height.saturating_sub(1);
                    let end_row = area.y + area.height.saturating_sub(1);
                    let end_column = planned
                        .get(shown.saturating_sub(1))
                        .map(Self::typed_row_used_width)
                        .unwrap_or(1)
                        .clamp(1, width)
                        - 1;
                    diff::draw_relative(
                        &mut self.backend,
                        commands.into_iter(),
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
                    return self.backend.hide_cursor();
                }
            }
        }

        let had_live = match known_had_live {
            Some(had_live) => had_live,
            None => self.clear_old_live()?,
        };
        self.draw_live_full(had_live, &planned, desired_height, shown, start)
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
        let next = self.render_rows_buffer(area, planned);
        self.prev_live = Some(next);
        self.backend.cursor = Some(Position {
            x: column - 1,
            y: area.y + area.height.saturating_sub(1),
        });
        self.viewport = area;
        self.last_live = Some((area.y, start, shown));
        self.backend.hide_cursor()
    }

    fn draw_viewer(&mut self) -> io::Result<()> {
        let width = self.screen.width.max(1);
        let height = self.screen.height.max(1);
        let planned =
            styled::layout_styled_lines(&self.viewer_lines, width as usize, self.palette.as_ref());
        let area = Rect::new(0, 0, width, height);
        let next = self.render_rows_buffer(area, &planned);
        let previous = self.prev_viewer.take();
        self.draw_diff(previous.as_ref(), &next)?;
        self.prev_viewer = Some(next);
        self.backend.hide_cursor()?;
        self.move_to(0, height.saturating_sub(1))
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
                let Some(cell) = buffer.cell(Position::new(
                    buffer.area.x + x as u16,
                    buffer.area.y + y as u16,
                )) else {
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
        } else if new_height > old_height {
            if self.resize_restores_scrollback {
                let delta = new_height - old_height;
                let restore = (self.pending_resize_push as usize).min(delta);
                let cap = new_height.saturating_sub(live);
                history = (history_at_width + restore).min(committed).min(cap);
                let restored = history.saturating_sub(history_at_width);
                self.pending_resize_push = self.pending_resize_push.saturating_sub(restored as u16);
            }
        }
        history = history.min(new_height.saturating_sub(live));
        self.history_rows = history.min(u16::MAX as usize) as u16;
    }

    fn reconcile_main_resize(&mut self, old_screen: Size, new_size: Size) -> io::Result<()> {
        let new_width = new_size.width.max(1);
        let old_live = self
            .prev_live
            .as_ref()
            .map(|buffer| {
                Self::live_reflow_heights(buffer, new_width)
                    .into_iter()
                    .sum::<usize>()
            })
            .unwrap_or(0);
        self.apply_resize_model(old_screen, new_size, old_live);
        Ok(())
    }

    /// Update the committed-row model of a hidden main screen resized
    /// while the alternate viewer is active. No bytes are sent to the
    /// hidden screen; the cursor is left on its last committed row.
    fn resize_hidden_main(&mut self, old_screen: Size, new_size: Size) {
        self.apply_resize_model(old_screen, new_size, 0);
        self.viewport = Rect::new(
            0,
            self.history_rows
                .min(new_size.height.max(1).saturating_sub(1)),
            new_size.width.max(1),
            self.viewport.height.max(1),
        );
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

    fn write_prepared_replay(
        &mut self,
        rows: &[styled::TypedLine],
        widths: Vec<u16>,
    ) -> io::Result<()> {
        self.backend.clear_for_replay(self.purge_scrollback)?;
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
        self.committed_widths = widths;
        self.history_rows = rows.len().min(screen_height as usize) as u16;
        self.pending_resize_push = 0;
        self.prev_live = None;
        self.prev_viewer = None;
        self.last_live = None;
        let y = self.history_rows.min(screen_height.saturating_sub(1));
        self.viewport = Rect::new(0, y, width, 1);
        self.draw_live_action(Some(false))
    }

    /// Leave every terminal mode this sink can own in a usable state after
    /// an exit or write error: main screen, pointer capture off, default
    /// style, visible cursor. Best-effort across independent failures.
    fn restore_terminal_modes(&mut self) -> io::Result<()> {
        let mut first_error = None;
        if self.in_viewer {
            match self.backend.leave_alternate_screen() {
                Ok(()) => {
                    self.in_viewer = false;
                    self.viewer_lines.clear();
                    self.prev_viewer = None;
                    self.screen = self.main_screen;
                    self.backend.size_override = Some(self.screen);
                }
                Err(error) => first_error = Some(error),
            }
        }
        if self.pointer_capture {
            self.pointer_capture = false;
            if let Err(error) = queue!(self.backend, crossterm::event::DisableMouseCapture) {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
        for result in [
            self.reset_style(),
            self.backend.show_cursor(),
            self.backend.flush(),
        ] {
            if let Err(error) = result {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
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
        if self.in_viewer {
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
        self.backend.set_basic_ansi(matches!(
            capability,
            crate::terminal::frontend::theme::ColorCapability::Ansi16
        ));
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
        if self.in_viewer {
            return Ok(());
        }
        self.synchronized(|sink| {
            sink.flush_commits_inner()?;
            sink.draw_live_action(None)
        })
    }

    fn replace_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.ensure_usable()?;
        if self.in_viewer {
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

    fn live(&mut self, lines: &[String]) -> io::Result<()> {
        self.live_styled(&styled::from_plain_lines(lines))
    }

    fn live_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.ensure_usable()?;
        if self.live_lines == lines && self.last_live.is_some() {
            return Ok(());
        }
        self.live_lines = lines.to_vec();
        if self.in_viewer {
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
        if enabled {
            queue!(self.backend, crossterm::event::EnableMouseCapture)?;
        } else {
            queue!(self.backend, crossterm::event::DisableMouseCapture)?;
        }
        Ok(())
    }

    fn enter_viewer(&mut self) -> io::Result<()> {
        self.ensure_usable()?;
        // Remove the inline live frame before switching screens so a
        // main-screen resize behind the alternate screen cannot reflow
        // live rows into history. Leave the saved main cursor on the last
        // committed row; the frame is redrawn from live_lines on exit.
        self.synchronized(|sink| {
            let had_live = sink.clear_old_live()?;
            if had_live && sink.history_rows > 0 {
                sink.move_cursor_up()?;
            }
            sink.prev_live = None;
            sink.backend.enter_alternate_screen()?;
            sink.in_viewer = true;
            sink.main_screen = sink.screen;
            sink.viewer_lines.clear();
            sink.prev_viewer = None;
            sink.clear_screen_all()
        })
    }

    fn viewer(&mut self, lines: &[String]) -> io::Result<()> {
        self.viewer_styled(&styled::from_plain_lines(lines))
    }

    fn viewer_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.ensure_usable()?;
        if !self.in_viewer || self.viewer_lines == lines {
            return Ok(());
        }
        self.viewer_lines = lines.to_vec();
        self.synchronized(|sink| sink.draw_viewer())
    }

    fn exit_viewer(&mut self) -> io::Result<()> {
        self.ensure_usable()?;
        if !self.in_viewer {
            return Ok(());
        }
        self.synchronized(|sink| {
            if let Err(error) = sink.backend.leave_alternate_screen() {
                let _ = sink.restore_terminal_modes();
                return Err(error);
            }
            sink.in_viewer = false;
            sink.viewer_lines.clear();
            sink.prev_viewer = None;
            sink.screen = sink.main_screen;
            sink.backend.size_override = Some(sink.screen);
            let result = if let Some(mut rows) = sink.pending_replacement.take() {
                rows.append(&mut sink.pending_commits);
                sink.replay_structured_lines(&rows)
            } else {
                sink.flush_commits_inner()?;
                sink.draw_live_action(None)
            };
            if let Err(error) = result {
                let _ = sink.restore_terminal_modes();
                return Err(error);
            }
            Ok(())
        })
    }

    fn resize(&mut self, width: u16, height: u16) -> io::Result<()> {
        self.ensure_usable()?;
        let width = width.max(1);
        let height = height.max(1);
        let new_size = Size { width, height };
        if new_size == self.screen {
            return Ok(());
        }
        if self.in_viewer {
            self.synchronized(|sink| {
                let old_main = sink.main_screen;
                sink.resize_hidden_main(old_main, new_size);
                sink.main_screen = new_size;
                sink.screen = new_size;
                sink.backend.size_override = Some(new_size);
                sink.clear_screen_all()?;
                sink.prev_viewer = None;
                if !sink.viewer_lines.is_empty() {
                    sink.draw_viewer()?;
                }
                Ok(())
            })?;
            return Ok(());
        }
        self.synchronized(|sink| {
            let old_screen = sink.screen;
            sink.reconcile_main_resize(old_screen, new_size)?;
            sink.screen = new_size;
            sink.main_screen = new_size;
            sink.backend.size_override = Some(new_size);
            let had_live = sink.clear_old_live()?;
            sink.draw_live_action(Some(had_live))
        })
    }

    fn finish(&mut self) -> io::Result<()> {
        let mut first_error = None;
        if self.in_viewer && !self.failed {
            if let Err(error) = self.exit_viewer() {
                first_error = Some(error);
            }
        }
        if let Err(error) = self.restore_terminal_modes() {
            if first_error.is_none() {
                first_error = Some(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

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
            fn enter_viewer(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn viewer(&mut self, _lines: &[String]) -> io::Result<()> {
                Ok(())
            }
            fn exit_viewer(&mut self) -> io::Result<()> {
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
            &"─".repeat(80),
            80,
            Style::default().fg(RatColor::Blue),
        );
        buffer.set_stringn(
            0,
            21,
            &" ".repeat(80),
            80,
            Style::default().bg(RatColor::Red),
        );
        buffer.set_stringn(
            0,
            22,
            &" ".repeat(80),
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
    fn tracked_cursor_survives_alternate_screen_round_trip() {
        let (mut backend, written) = tracked_backend();
        assert_eq!(backend.get_cursor_position().unwrap().y, 0);
        backend
            .set_cursor_position(Position { x: 4, y: 9 })
            .unwrap();
        backend.enter_alternate_screen().unwrap();
        backend
            .set_cursor_position(Position { x: 1, y: 2 })
            .unwrap();
        backend.leave_alternate_screen().unwrap();
        assert_eq!(
            backend.get_cursor_position().unwrap(),
            Position { x: 4, y: 9 }
        );
        let bytes = written_bytes(&written);
        assert!(bytes.windows(8).any(|w| w == b"\x1b[?1049h"));
        assert!(bytes.windows(8).any(|w| w == b"\x1b[?1049l"));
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
            "mote: offline scripted model".to_string(),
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
            text.contains("offline scripted model"),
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
            "mote: offline scripted model - no provider is configured; connect one with /login"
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
                .any(|line| line.plain_text().contains("offline"))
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
            "mote: offline scripted model - no provider is configured; connect one with /login"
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
